use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Action, Role, TeamRole, validate_owner, validate_team};
use kibotos_db::orgs::{self, NewOrg, Org, OrgAccess, OrgPatch, Owner, UserOrg};
use kibotos_db::repos::{self, Member};
use kibotos_db::teams::{self, Team, TeamDetail, TeamGrant, TeamMember, TeamPatch};
use kibotos_db::users::{self, User};
use serde::Deserialize;
use utoipa::ToSchema;

use super::{Json, Path, check_len};
use crate::app::AppState;
use crate::auth::Auth;
use crate::error::{AppError, ErrorBody};

const MAX_DISPLAY_NAME: usize = 100;
const MAX_DESCRIPTION: usize = 500;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OrgRequest {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OrgUpdateRequest {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RoleRequest {
    role: Role,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamRequest {
    name: String,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamUpdateRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GrantRequest {
    /// reporter, developer or maintainer
    role: Role,
}

fn missing(name: &str) -> bool {
    name.contains('\0')
}

async fn org(state: &AppState, auth: Option<&Auth>, name: &str) -> Result<OrgAccess, AppError> {
    if missing(name) {
        return Err(AppError::NotFound);
    }
    orgs::find(&state.db, name, auth.map(|auth| auth.user.id))
        .await?
        .ok_or(AppError::NotFound)
}

async fn owned(state: &AppState, auth: &Auth, name: &str) -> Result<OrgAccess, AppError> {
    let access = org(state, Some(auth), name).await?;
    auth.require(Action::Write)?;
    if access.role != Some(Role::Owner) {
        return Err(AppError::Forbidden);
    }
    Ok(access)
}

async fn user(state: &AppState, username: &str) -> Result<User, AppError> {
    if missing(username) {
        return Err(AppError::NotFound);
    }
    users::find_by_username(&state.db, username)
        .await?
        .ok_or(AppError::NotFound)
}

async fn team(state: &AppState, org: &Org, name: &str) -> Result<Team, AppError> {
    if missing(name) {
        return Err(AppError::NotFound);
    }
    teams::find(&state.db, org.id, name)
        .await?
        .ok_or(AppError::NotFound)
}

async fn readable_team(
    state: &AppState,
    auth: Option<&Auth>,
    org_name: &str,
    name: &str,
) -> Result<Team, AppError> {
    let access = org(state, auth, org_name).await?;
    let team = team(state, &access.org, name).await?;
    let member = match auth {
        Some(auth) => teams::is_member(&state.db, team.id, auth.user.id).await?,
        None => false,
    };
    if access.role.is_none() && !member {
        return Err(AppError::NotFound);
    }
    if let Some(auth) = auth {
        auth.require(Action::Read)?;
    }
    Ok(team)
}

fn check_texts(display_name: Option<&str>, description: Option<&str>) -> Result<(), AppError> {
    if let Some(display_name) = display_name {
        check_len("display_name", display_name, MAX_DISPLAY_NAME)?;
    }
    if let Some(description) = description {
        check_len("description", description, MAX_DESCRIPTION)?;
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/owners/{name}",
    operation_id = "show_owner",
    tag = "orgs",
    security((), ("session" = []), ("token" = [])),
    params(("name" = String, Path, description = "User or organization name")),
    responses(
        (status = 200, description = "Whether the name is a user or an organization, and your role in it", body = Owner),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn owner(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path(name): Path<String>,
) -> Result<Json<Owner>, AppError> {
    if missing(&name) {
        return Err(AppError::NotFound);
    }
    let viewer = auth.map(|auth| auth.user.id);
    orgs::owner(&state.db, &name, viewer)
        .await?
        .map(Json)
        .ok_or(AppError::NotFound)
}

#[utoipa::path(
    post,
    path = "/orgs",
    operation_id = "create_org",
    tag = "orgs",
    security(("session" = []), ("token" = [])),
    request_body = OrgRequest,
    responses(
        (status = 201, description = "Organization created with you as its owner", body = Org),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 409, description = "name_taken: a user or organization has the name", body = ErrorBody),
        (status = 422, description = "invalid name (rules or reserved), display_name or description", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<OrgRequest>,
) -> Result<(StatusCode, Json<Org>), AppError> {
    auth.require(Action::Write)?;
    validate_owner(&request.name).map_err(|err| AppError::invalid("name", err.to_string()))?;
    check_texts(
        request.display_name.as_deref(),
        request.description.as_deref(),
    )?;
    let org = orgs::create(
        &state.db,
        NewOrg {
            name: &request.name,
            display_name: request.display_name.as_deref().unwrap_or_default(),
            description: request.description.as_deref().unwrap_or_default(),
        },
        auth.user.id,
    )
    .await?;
    tracing::info!(org = org.id, name = %org.name, by = auth.user.id, "organization created");
    Ok((StatusCode::CREATED, Json(org)))
}

#[utoipa::path(
    patch,
    path = "/orgs/{org}",
    operation_id = "update_org",
    tag = "orgs",
    security(("session" = []), ("token" = [])),
    params(("org" = String, Path, description = "Organization name")),
    request_body = OrgUpdateRequest,
    responses(
        (status = 200, description = "Updated organization", body = Org),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid display_name or description", body = ErrorBody),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path(name): Path<String>,
    Json(request): Json<OrgUpdateRequest>,
) -> Result<Json<Org>, AppError> {
    let access = owned(&state, &auth, &name).await?;
    check_texts(
        request.display_name.as_deref(),
        request.description.as_deref(),
    )?;
    let org = orgs::update(
        &state.db,
        access.org.id,
        OrgPatch {
            display_name: request.display_name.as_deref(),
            description: request.description.as_deref(),
        },
    )
    .await?;
    Ok(Json(org))
}

#[utoipa::path(
    get,
    path = "/user/orgs",
    operation_id = "my_orgs",
    tag = "orgs",
    security(("session" = []), ("token" = [])),
    responses(
        (status = 200, description = "Organizations you belong to, by name, with your role", body = Vec<UserOrg>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
    )
)]
pub async fn mine(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<UserOrg>>, AppError> {
    auth.require(Action::Read)?;
    Ok(Json(orgs::for_user(&state.db, auth.user.id).await?))
}

#[utoipa::path(
    get,
    path = "/orgs/{org}/members",
    operation_id = "list_org_members",
    tag = "orgs",
    security((), ("session" = []), ("token" = [])),
    params(("org" = String, Path, description = "Organization name")),
    responses(
        (status = 200, description = "Members, owners first, then by name", body = Vec<Member>),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn members(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path(name): Path<String>,
) -> Result<Json<Vec<Member>>, AppError> {
    let access = org(&state, auth.as_ref(), &name).await?;
    if let Some(auth) = &auth {
        auth.require(Action::Read)?;
    }
    Ok(Json(orgs::members(&state.db, access.org.id).await?))
}

#[utoipa::path(
    put,
    path = "/orgs/{org}/members/{username}",
    operation_id = "set_org_member",
    tag = "orgs",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("username" = String, Path, description = "User to add or change"),
    ),
    request_body = RoleRequest,
    responses(
        (status = 200, description = "The member with the role, which reaches every repository of the organization", body = Member),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the organization or the user", body = ErrorBody),
        (status = 409, description = "last_owner: the organization would have no owner", body = ErrorBody),
    )
)]
pub async fn set_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, username)): Path<(String, String)>,
    Json(request): Json<RoleRequest>,
) -> Result<Json<Member>, AppError> {
    let access = owned(&state, &auth, &name).await?;
    let user = user(&state, &username).await?;
    let member = orgs::set_member(&state.db, access.org.id, user.id, request.role).await?;
    tracing::info!(
        org = access.org.id,
        user = user.id,
        role = request.role.as_str(),
        by = auth.user.id,
        "organization member set"
    );
    Ok(Json(member))
}

#[utoipa::path(
    delete,
    path = "/orgs/{org}/members/{username}",
    operation_id = "remove_org_member",
    tag = "orgs",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("username" = String, Path, description = "Member to remove; members may remove themselves"),
    ),
    responses(
        (status = 204, description = "The user is no longer a member"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner and not yourself, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the organization or the user", body = ErrorBody),
        (status = 409, description = "last_owner: the organization would have no owner", body = ErrorBody),
    )
)]
pub async fn remove_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, username)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    let access = org(&state, Some(&auth), &name).await?;
    auth.require(Action::Write)?;
    let user = user(&state, &username).await?;
    if access.role != Some(Role::Owner) && user.id != auth.user.id {
        return Err(AppError::Forbidden);
    }
    if orgs::remove_member(&state.db, access.org.id, user.id).await? {
        tracing::info!(
            org = access.org.id,
            user = user.id,
            by = auth.user.id,
            "organization member removed"
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/orgs/{org}/teams",
    operation_id = "list_teams",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(("org" = String, Path, description = "Organization name")),
    responses(
        (status = 200, description = "Every team for organization members; only your own teams otherwise", body = Vec<Team>),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found, also for someone in no team of the organization", body = ErrorBody),
    )
)]
pub async fn teams(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path(name): Path<String>,
) -> Result<Json<Vec<Team>>, AppError> {
    let access = org(&state, auth.as_ref(), &name).await?;
    let Some(auth) = auth else {
        return Err(AppError::NotFound);
    };
    let only = access.role.is_none().then_some(auth.user.id);
    let listed = teams::list(&state.db, access.org.id, only).await?;
    if only.is_some() && listed.is_empty() {
        return Err(AppError::NotFound);
    }
    auth.require(Action::Read)?;
    Ok(Json(listed))
}

#[utoipa::path(
    post,
    path = "/orgs/{org}/teams",
    operation_id = "create_team",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(("org" = String, Path, description = "Organization name")),
    request_body = TeamRequest,
    responses(
        (status = 201, description = "Team created, with no members and no repositories", body = Team),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 409, description = "team_exists", body = ErrorBody),
        (status = 422, description = "invalid name or description", body = ErrorBody),
    )
)]
pub async fn create_team(
    State(state): State<AppState>,
    auth: Auth,
    Path(name): Path<String>,
    Json(request): Json<TeamRequest>,
) -> Result<(StatusCode, Json<Team>), AppError> {
    let access = owned(&state, &auth, &name).await?;
    validate_team(&request.name).map_err(|err| AppError::invalid("name", err.to_string()))?;
    let description = request.description.unwrap_or_default();
    check_len("description", &description, MAX_DESCRIPTION)?;
    let team = teams::create(&state.db, access.org.id, &request.name, &description).await?;
    tracing::info!(
        org = access.org.id,
        team = team.id,
        by = auth.user.id,
        "team created"
    );
    Ok((StatusCode::CREATED, Json(team)))
}

#[utoipa::path(
    get,
    path = "/orgs/{org}/teams/{team}",
    operation_id = "show_team",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("team" = String, Path, description = "Team name"),
    ),
    responses(
        (status = 200, description = "The team with its members and repository grants", body = TeamDetail),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found, also for someone in neither the organization nor the team", body = ErrorBody),
    )
)]
pub async fn show_team(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((name, team_name)): Path<(String, String)>,
) -> Result<Json<TeamDetail>, AppError> {
    let team = readable_team(&state, auth.as_ref(), &name, &team_name).await?;
    Ok(Json(teams::detail(&state.db, &team).await?))
}

#[utoipa::path(
    patch,
    path = "/orgs/{org}/teams/{team}",
    operation_id = "update_team",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("team" = String, Path, description = "Team name"),
    ),
    request_body = TeamUpdateRequest,
    responses(
        (status = 200, description = "Updated team", body = TeamDetail),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 409, description = "team_exists", body = ErrorBody),
        (status = 422, description = "invalid name or description", body = ErrorBody),
    )
)]
pub async fn update_team(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, team_name)): Path<(String, String)>,
    Json(request): Json<TeamUpdateRequest>,
) -> Result<Json<TeamDetail>, AppError> {
    let access = owned(&state, &auth, &name).await?;
    let team = team(&state, &access.org, &team_name).await?;
    if let Some(name) = &request.name {
        validate_team(name).map_err(|err| AppError::invalid("name", err.to_string()))?;
    }
    if let Some(description) = &request.description {
        check_len("description", description, MAX_DESCRIPTION)?;
    }
    let team = teams::update(
        &state.db,
        team.id,
        TeamPatch {
            name: request.name.as_deref(),
            description: request.description.as_deref(),
        },
    )
    .await?;
    Ok(Json(teams::detail(&state.db, &team).await?))
}

#[utoipa::path(
    delete,
    path = "/orgs/{org}/teams/{team}",
    operation_id = "delete_team",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("team" = String, Path, description = "Team name"),
    ),
    responses(
        (status = 204, description = "Team deleted; its members lose the access it granted"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn delete_team(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, team_name)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    let access = owned(&state, &auth, &name).await?;
    let team = team(&state, &access.org, &team_name).await?;
    teams::delete(&state.db, team.id).await?;
    tracing::info!(
        org = access.org.id,
        team = team.id,
        by = auth.user.id,
        "team deleted"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/orgs/{org}/teams/{team}/members/{username}",
    operation_id = "add_team_member",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("team" = String, Path, description = "Team name"),
        ("username" = String, Path, description = "User to add; they need not be in the organization"),
    ),
    responses(
        (status = 200, description = "The team member", body = TeamMember),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the organization, the team or the user", body = ErrorBody),
    )
)]
pub async fn add_team_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, team_name, username)): Path<(String, String, String)>,
) -> Result<Json<TeamMember>, AppError> {
    let access = owned(&state, &auth, &name).await?;
    let team = team(&state, &access.org, &team_name).await?;
    let user = user(&state, &username).await?;
    let member = teams::set_member(&state.db, team.id, user.id).await?;
    tracing::info!(
        team = team.id,
        user = user.id,
        by = auth.user.id,
        "team member added"
    );
    Ok(Json(member))
}

#[utoipa::path(
    delete,
    path = "/orgs/{org}/teams/{team}/members/{username}",
    operation_id = "remove_team_member",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("team" = String, Path, description = "Team name"),
        ("username" = String, Path, description = "Member to remove"),
    ),
    responses(
        (status = 204, description = "The user is no longer in the team"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the organization, the team or the user", body = ErrorBody),
    )
)]
pub async fn remove_team_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, team_name, username)): Path<(String, String, String)>,
) -> Result<StatusCode, AppError> {
    let access = owned(&state, &auth, &name).await?;
    let team = team(&state, &access.org, &team_name).await?;
    let user = user(&state, &username).await?;
    teams::remove_member(&state.db, team.id, user.id).await?;
    tracing::info!(
        team = team.id,
        user = user.id,
        by = auth.user.id,
        "team member removed"
    );
    Ok(StatusCode::NO_CONTENT)
}

async fn org_repo(state: &AppState, access: &OrgAccess, repo: &str) -> Result<i64, AppError> {
    if missing(repo) {
        return Err(AppError::NotFound);
    }
    repos::find(&state.db, &access.org.name, repo, None)
        .await?
        .map(|found| found.repo.id)
        .ok_or(AppError::NotFound)
}

#[utoipa::path(
    put,
    path = "/orgs/{org}/teams/{team}/repos/{repo}",
    operation_id = "grant_team_repo",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("team" = String, Path, description = "Team name"),
        ("repo" = String, Path, description = "Repository of the organization"),
    ),
    request_body = GrantRequest,
    responses(
        (status = 200, description = "Every team member gets the role on the repository", body = TeamGrant),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the organization, the team, or no such repository in the organization", body = ErrorBody),
        (status = 422, description = "invalid role: teams grant reporter, developer or maintainer", body = ErrorBody),
    )
)]
pub async fn grant(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, team_name, repo)): Path<(String, String, String)>,
    Json(request): Json<GrantRequest>,
) -> Result<Json<TeamGrant>, AppError> {
    let access = owned(&state, &auth, &name).await?;
    let team = team(&state, &access.org, &team_name).await?;
    let role = TeamRole::try_from(request.role)
        .map_err(|_| AppError::invalid("role", "role must be reporter, developer or maintainer"))?;
    let repo_id = org_repo(&state, &access, &repo).await?;
    let granted = teams::set_grant(&state.db, team.id, access.org.id, repo_id, role).await?;
    tracing::info!(
        team = team.id,
        repo = repo_id,
        role = role.as_str(),
        by = auth.user.id,
        "team grant set"
    );
    Ok(Json(granted))
}

#[utoipa::path(
    delete,
    path = "/orgs/{org}/teams/{team}/repos/{repo}",
    operation_id = "revoke_team_repo",
    tag = "teams",
    security(("session" = []), ("token" = [])),
    params(
        ("org" = String, Path, description = "Organization name"),
        ("team" = String, Path, description = "Team name"),
        ("repo" = String, Path, description = "Repository of the organization"),
    ),
    responses(
        (status = 204, description = "The team no longer grants a role on the repository"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the organization, the team, or no such repository in the organization", body = ErrorBody),
    )
)]
pub async fn revoke(
    State(state): State<AppState>,
    auth: Auth,
    Path((name, team_name, repo)): Path<(String, String, String)>,
) -> Result<StatusCode, AppError> {
    let access = owned(&state, &auth, &name).await?;
    let team = team(&state, &access.org, &team_name).await?;
    let repo_id = org_repo(&state, &access, &repo).await?;
    teams::remove_grant(&state.db, team.id, repo_id).await?;
    tracing::info!(
        team = team.id,
        repo = repo_id,
        by = auth.user.id,
        "team grant removed"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::{TestApp, unknown};

    async fn org(app: &TestApp, cookie: &str, name: &str) -> Value {
        let reply = app
            .post("/orgs")
            .cookie(cookie)
            .json(json!({ "name": name, "display_name": "Acme Inc", "description": "rockets" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json
    }

    fn names(list: &Value, key: &str) -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|item| item[key].as_str().unwrap().to_owned())
            .collect()
    }

    #[sqlx::test]
    async fn orgs_are_created_shown_and_edited_by_owners(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let created = org(&app, &alice, "acme").await;
        assert_eq!(
            (
                &created["name"],
                &created["display_name"],
                &created["description"]
            ),
            (&json!("acme"), &json!("Acme Inc"), &json!("rockets"))
        );
        assert!(created.get("id").is_none());

        let shown = app.get("/owners/acme").cookie(&alice).send().await;
        assert_eq!(
            (&shown.json["kind"], &shown.json["role"]),
            (&json!("org"), &json!("owner"))
        );
        let anonymous = app.get("/owners/acme").send().await;
        assert_eq!(anonymous.json["role"], Value::Null);
        let user = app.get("/owners/bob").send().await;
        assert_eq!(
            (&user.json["kind"], &user.json["name"]),
            (&json!("user"), &json!("bob"))
        );
        assert_eq!(
            app.get("/owners/nobody").send().await.status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.get("/owners/a%00b").send().await.status,
            StatusCode::NOT_FOUND
        );

        let mine = app.get("/user/orgs").cookie(&alice).send().await;
        assert_eq!(mine.json[0]["org"]["name"], "acme");
        assert_eq!(mine.json[0]["role"], "owner");
        assert_eq!(
            app.get("/user/orgs").cookie(&bob).send().await.json,
            json!([])
        );
        assert_eq!(
            app.get("/user/orgs").send().await.status,
            StatusCode::UNAUTHORIZED
        );

        let patched = app
            .patch("/orgs/acme")
            .cookie(&alice)
            .json(json!({ "description": "more rockets" }))
            .send()
            .await;
        assert_eq!(
            (patched.status, &patched.json["description"]),
            (StatusCode::OK, &json!("more rockets"))
        );
        assert_eq!(patched.json["display_name"], "Acme Inc");
        let refused = app
            .patch("/orgs/acme")
            .cookie(&bob)
            .json(json!({}))
            .send()
            .await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
        let bad = app
            .patch("/orgs/acme")
            .cookie(&alice)
            .json(json!({ "description": "x".repeat(501) }))
            .send()
            .await;
        assert_eq!(
            (bad.status, bad.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "description")
        );
        assert_eq!(
            app.patch("/orgs/nope")
                .cookie(&alice)
                .json(json!({}))
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        let read = app.token(&alice, &["repo:read"]).await;
        assert_eq!(
            app.patch("/orgs/acme")
                .bearer(&read)
                .json(json!({}))
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );
    }

    #[sqlx::test]
    async fn org_names_share_the_user_namespace_and_its_rules(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        org(&app, &alice, "acme").await;
        for (name, status, code) in [
            ("acme", StatusCode::CONFLICT, "name_taken"),
            ("alice", StatusCode::CONFLICT, "name_taken"),
            ("search", StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            ("Acme", StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            ("../x", StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
        ] {
            let reply = app
                .post("/orgs")
                .cookie(&alice)
                .json(json!({ "name": name }))
                .send()
                .await;
            assert_eq!((reply.status, reply.code()), (status, code), "{name}");
        }
        let signup = app
            .post("/auth/signup")
            .json(json!({ "username": "acme", "email": "acme@example.com", "password": super::super::testing::PASSWORD }))
            .send()
            .await;
        assert_eq!(
            signup.status,
            StatusCode::CONFLICT,
            "a user can't take an org's name"
        );
        assert_eq!(
            app.post("/orgs")
                .json(json!({ "name": "x" }))
                .send()
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test]
    async fn owners_manage_members_and_one_owner_always_stays(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let carol = app.signup("carol").await;
        org(&app, &alice, "acme").await;
        let put = |cookie: &str, user: &str, role: &str| {
            app.put(&format!("/orgs/acme/members/{user}"))
                .cookie(cookie)
                .json(json!({ "role": role }))
        };
        let added = put(&alice, "bob", "developer").send().await;
        assert_eq!(
            added.json,
            json!({ "username": "bob", "display_name": "", "role": "developer" })
        );
        let members = app.get("/orgs/acme/members").send().await;
        assert_eq!(names(&members.json, "username"), ["alice", "bob"]);
        assert_eq!(
            put(&bob, "carol", "reporter").send().await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            put(&alice, "nobody", "reporter").send().await.status,
            StatusCode::NOT_FOUND
        );
        let last = put(&alice, "alice", "maintainer").send().await;
        assert_eq!(
            (last.status, last.code()),
            (StatusCode::CONFLICT, "last_owner")
        );
        let leave = app
            .delete("/orgs/acme/members/alice")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(
            (leave.status, leave.code()),
            (StatusCode::CONFLICT, "last_owner")
        );
        assert_eq!(
            app.delete("/orgs/acme/members/bob")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.delete("/orgs/acme/members/bob")
                .cookie(&bob)
                .send()
                .await
                .status,
            StatusCode::NO_CONTENT,
            "members leave on their own"
        );
        put(&alice, "carol", "owner").send().await;
        assert_eq!(
            app.delete("/orgs/acme/members/alice")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.get("/orgs/nope/members").send().await.status,
            StatusCode::NOT_FOUND
        );
        let bad = app
            .put("/orgs/acme/members/bob")
            .cookie(&carol)
            .json(json!({ "role": "admin" }))
            .send()
            .await;
        assert_eq!(
            (bad.status, bad.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "role")
        );
    }

    #[sqlx::test]
    async fn teams_are_visible_to_org_and_team_members_only(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let carol = app.signup("carol").await;
        let dave = app.signup("dave").await;
        org(&app, &alice, "acme").await;
        app.put("/orgs/acme/members/bob")
            .cookie(&alice)
            .json(json!({ "role": "reporter" }))
            .send()
            .await;
        let created = app
            .post("/orgs/acme/teams")
            .cookie(&alice)
            .json(json!({ "name": "devs", "description": "the devs" }))
            .send()
            .await;
        assert_eq!(created.status, StatusCode::CREATED);
        assert_eq!(
            created.json,
            json!({ "name": "devs", "description": "the devs", "members": 0, "repos": 0 })
        );
        app.post("/orgs/acme/teams")
            .cookie(&alice)
            .json(json!({ "name": "ops" }))
            .send()
            .await;
        let member = app
            .put("/orgs/acme/teams/devs/members/carol")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(
            member.json,
            json!({ "username": "carol", "display_name": "" })
        );

        assert_eq!(
            names(
                &app.get("/orgs/acme/teams").cookie(&bob).send().await.json,
                "name"
            ),
            ["devs", "ops"]
        );
        assert_eq!(
            names(
                &app.get("/orgs/acme/teams").cookie(&carol).send().await.json,
                "name"
            ),
            ["devs"]
        );
        for cookie in [Some(&dave), None] {
            let mut call = app.get("/orgs/acme/teams");
            if let Some(cookie) = cookie {
                call = call.cookie(cookie);
            }
            assert_eq!(call.send().await.status, StatusCode::NOT_FOUND);
        }
        assert_eq!(
            app.get("/orgs/acme/teams/devs")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::OK
        );
        assert_eq!(
            app.get("/orgs/acme/teams/ops")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.get("/orgs/acme/teams/devs")
                .cookie(&dave)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.get("/orgs/acme/teams/devs").send().await.status,
            StatusCode::NOT_FOUND
        );

        for (body, status, field) in [
            (json!({ "name": "devs" }), StatusCode::CONFLICT, ""),
            (
                json!({ "name": "Devs" }),
                StatusCode::UNPROCESSABLE_ENTITY,
                "name",
            ),
            (
                json!({ "name": "x", "description": "d".repeat(501) }),
                StatusCode::UNPROCESSABLE_ENTITY,
                "description",
            ),
        ] {
            let reply = app
                .post("/orgs/acme/teams")
                .cookie(&alice)
                .json(body)
                .send()
                .await;
            assert_eq!((reply.status, reply.field()), (status, field));
        }
        assert_eq!(
            app.post("/orgs/acme/teams")
                .cookie(&bob)
                .json(json!({ "name": "x" }))
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        let renamed = app
            .patch("/orgs/acme/teams/ops")
            .cookie(&alice)
            .json(json!({ "name": "sre" }))
            .send()
            .await;
        assert_eq!(
            (renamed.status, &renamed.json["name"]),
            (StatusCode::OK, &json!("sre"))
        );
        let clash = app
            .patch("/orgs/acme/teams/sre")
            .cookie(&alice)
            .json(json!({ "name": "devs" }))
            .send()
            .await;
        assert_eq!(
            (clash.status, clash.code()),
            (StatusCode::CONFLICT, "team_exists")
        );
        assert_eq!(
            app.delete("/orgs/acme/teams/sre")
                .cookie(&bob)
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.delete("/orgs/acme/teams/sre")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.delete("/orgs/acme/teams/sre")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.put("/orgs/acme/teams/devs/members/nobody")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.delete("/orgs/acme/teams/devs/members/carol")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.get("/orgs/acme/teams/devs")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
    }

    async fn role(app: &TestApp, cookie: &str, path: &str) -> (StatusCode, Value) {
        let reply = app.get(path).cookie(cookie).send().await;
        (reply.status, reply.json["role"].clone())
    }

    #[sqlx::test]
    async fn grants_stay_inside_the_org_and_stop_at_maintainer(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let carol = app.signup("carol").await;
        org(&app, &alice, "acme").await;
        let repo = app
            .post("/repos")
            .cookie(&alice)
            .json(json!({ "name": "app", "owner": "acme" }))
            .send()
            .await;
        assert_eq!(
            (repo.status, &repo.json["owner"], &repo.json["role"]),
            (StatusCode::CREATED, &json!("acme"), &json!("owner"))
        );
        app.repo(&alice, "personal", "private").await;
        app.post("/orgs/acme/teams")
            .cookie(&alice)
            .json(json!({ "name": "devs" }))
            .send()
            .await;
        app.put("/orgs/acme/teams/devs/members/carol")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(
            role(&app, &carol, "/repos/acme/app").await.0,
            StatusCode::NOT_FOUND
        );

        let grant = |repo: &str, role: &str| {
            app.put(&format!("/orgs/acme/teams/devs/repos/{repo}"))
                .cookie(&alice)
                .json(json!({ "role": role }))
        };
        let granted = grant("app", "developer").send().await;
        assert_eq!(granted.json, json!({ "name": "app", "role": "developer" }));
        assert_eq!(
            role(&app, &carol, "/repos/acme/app").await,
            (StatusCode::OK, json!("developer"))
        );
        let owner = grant("app", "owner").send().await;
        assert_eq!(
            (owner.status, owner.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "role")
        );
        assert_eq!(
            grant("personal", "reporter").send().await.status,
            StatusCode::NOT_FOUND,
            "alice/personal is not acme's"
        );
        assert_eq!(
            grant("nope", "reporter").send().await.status,
            StatusCode::NOT_FOUND
        );
        let detail = app.get("/orgs/acme/teams/devs").cookie(&carol).send().await;
        assert_eq!(
            detail.json["repos"],
            json!([{ "name": "app", "role": "developer" }])
        );
        assert_eq!(
            detail.json["members"],
            json!([{ "username": "carol", "display_name": "" }])
        );
        assert_eq!(
            app.delete("/repos/acme/app")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.delete("/orgs/acme/teams/devs/repos/app")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.delete("/orgs/acme/teams/devs/repos/app")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            role(&app, &carol, "/repos/acme/app").await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        for (call, body, field) in [
            (
                app.post("/orgs"),
                json!({ "name": "acme", "displayName": "Acme" }),
                "displayName",
            ),
            (
                app.patch("/orgs/acme"),
                json!({ "desc": "Rockets" }),
                "desc",
            ),
            (
                app.put("/orgs/acme/members/bob"),
                json!({ "role": "member", "admin": true }),
                "admin",
            ),
            (
                app.post("/orgs/acme/teams"),
                json!({ "name": "devs", "permission": "write" }),
                "permission",
            ),
            (
                app.patch("/orgs/acme/teams/devs"),
                json!({ "title": "Developers" }),
                "title",
            ),
            (
                app.put("/orgs/acme/teams/devs/repos/kibotos"),
                json!({ "permission": "developer" }),
                "permission",
            ),
        ] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
