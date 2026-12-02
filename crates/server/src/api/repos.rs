use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Action, Role, Rules, Visibility, validate_repo};
use kibotos_db::orgs::{self, OwnerKind};
use kibotos_db::repos::{self, Member, NewRepo, Repo, RepoAccess, RepoPatch};
use kibotos_db::users;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{Json, Page, Path, Query, check_len};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};

const MAX_DESCRIPTION: usize = 500;
const MAX_APPROVALS: u8 = 5;

#[derive(Debug, Serialize, ToSchema)]
pub struct RepoDetail {
    #[serde(flatten)]
    repo: Repo,
    empty: bool,
    branches: usize,
    tags: usize,
    #[schema(required = true)]
    role: Option<Role>,
    open_issues: i64,
    open_pulls: i64,
    merge_checks: Rules,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct RepoFilter {
    /// Only repositories of this owner
    owner: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CollaboratorRequest {
    role: Role,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RepoRequest {
    name: String,
    /// You (the default) or an organization where you are maintainer or owner
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<Visibility>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TransferRequest {
    /// You, or an organization where you are maintainer or owner
    owner: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RepoUpdateRequest {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<Visibility>,
    /// Replaces the merge checks
    #[serde(default)]
    merge_checks: Option<Rules>,
}

async fn target(state: &AppState, auth: &Auth, owner: &str) -> Result<i64, AppError> {
    if owner == auth.user.username {
        return Ok(auth.user.id);
    }
    if owner.contains('\0') {
        return Err(AppError::NotFound);
    }
    let found = orgs::owner(&state.db, owner, Some(auth.user.id))
        .await?
        .ok_or(AppError::NotFound)?;
    match found.kind {
        OwnerKind::Org if found.role >= Some(Role::Maintainer) => Ok(found.id),
        _ => Err(AppError::Forbidden),
    }
}

async fn detail(state: &AppState, access: RepoAccess) -> Result<RepoDetail, AppError> {
    let repo = access.repo;
    let counts = match state.repos.stats(&repo.owner, &repo.name).await {
        Ok(counts) => counts,
        Err(kibotos_git::Error::Missing(_)) => {
            tracing::warn!(repo = repo.id, owner = %repo.owner, name = %repo.name, "repository directory missing");
            return Err(AppError::NotFound);
        }
        Err(err) => {
            tracing::error!(%err, repo = repo.id, owner = %repo.owner, name = %repo.name, "reading repository failed");
            return Err(err.into());
        }
    };
    Ok(RepoDetail {
        repo,
        empty: counts.empty,
        branches: counts.branches,
        tags: counts.tags,
        role: access.role,
        open_issues: access.open_issues,
        open_pulls: access.open_pulls,
        merge_checks: access.rules,
    })
}

#[utoipa::path(
    get,
    path = "/user/repos",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    params(Page),
    responses(
        (status = 200, description = "Repositories you own or collaborate on, 50 per page, recently updated first", body = Vec<Repo>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn mine(
    State(state): State<AppState>,
    auth: Auth,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Repo>>, AppError> {
    auth.require(Action::Read)?;
    let page = page.number()?;
    Ok(Json(
        repos::list_for_user(&state.db, auth.user.id, page).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/repos",
    operation_id = "list_repos",
    tag = "repos",
    security((), ("session" = []), ("token" = [])),
    params(Page, RepoFilter),
    responses(
        (status = 200, description = "Public repositories plus private ones you have a role on, 50 per page", body = Vec<Repo>),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 422, description = "invalid page or owner", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Query(page): Query<Page>,
    Query(filter): Query<RepoFilter>,
) -> Result<Json<Vec<Repo>>, AppError> {
    if let Some(auth) = &auth {
        auth.require(Action::Read)?;
    }
    let page = page.number()?;
    if let Some(owner) = &filter.owner {
        check_len("owner", owner, 63)?;
    }
    let viewer = auth.map(|auth| auth.user.id);
    let repos = repos::list_visible(&state.db, viewer, filter.owner.as_deref(), page).await?;
    Ok(Json(repos))
}

#[utoipa::path(
    post,
    path = "/repos",
    operation_id = "create_repo",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    request_body = RepoRequest,
    responses(
        (status = 201, description = "Repository created under your account or the organization, private unless asked", body = RepoDetail),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the owner is another user or an organization where you are below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: no user or organization is named owner", body = ErrorBody),
        (status = 409, description = "repo_exists; or path_occupied: a folder with commits is already on the server's disk at that path", body = ErrorBody),
        (status = 422, description = "invalid name or description", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<RepoRequest>,
) -> Result<(StatusCode, Json<RepoDetail>), AppError> {
    auth.require(Action::Write)?;
    validate_repo(&request.name).map_err(|err| AppError::invalid("name", err.to_string()))?;
    let description = request.description.unwrap_or_default();
    check_len("description", &description, MAX_DESCRIPTION)?;
    let owner_id = match &request.owner {
        Some(owner) => target(&state, &auth, owner).await?,
        None => auth.user.id,
    };

    let mut tx = state.db.begin().await?;
    let repo = repos::insert(
        &mut tx,
        NewRepo {
            owner_id,
            name: &request.name,
            description: &description,
            visibility: request.visibility.unwrap_or(Visibility::Private),
        },
    )
    .await?;
    state
        .repos
        .init_bare(&repo.owner, &repo.name, repo.id)
        .await
        .inspect_err(|err| tracing::error!(%err, repo = repo.id, owner = %repo.owner, name = %repo.name, "creating repository on disk failed"))?;
    tx.commit().await?;
    tracing::info!(repo = repo.id, owner = %repo.owner, name = %repo.name, by = auth.user.id, "repository created");
    let role = repos::find(&state.db, &repo.owner, &repo.name, Some(auth.user.id))
        .await?
        .and_then(|access| access.role);
    let detail = detail(
        &state,
        RepoAccess {
            repo,
            role,
            open_issues: 0,
            open_pulls: 0,
            rules: Rules::default(),
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(detail)))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}",
    tag = "repos",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "The repository, whether it has any refs, its branch and tag counts, your role, open issue and pull request counts, and its merge checks", body = RepoDetail),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found, also for a private repository you cannot read or one being deleted", body = ErrorBody),
    )
)]
pub async fn show(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<RepoDetail>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    Ok(Json(detail(&state, access).await?))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = RepoUpdateRequest,
    responses(
        (status = 200, description = "Updated repository", body = RepoDetail),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid description or merge_checks (required_approvals 0 to 5)", body = ErrorBody),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<RepoUpdateRequest>,
) -> Result<Json<RepoDetail>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage).await?;
    if let Some(description) = &request.description {
        check_len("description", description, MAX_DESCRIPTION)?;
    }
    if let Some(rules) = &request.merge_checks
        && rules.required_approvals > MAX_APPROVALS
    {
        return Err(AppError::invalid(
            "merge_checks",
            format!("required_approvals must be 0 to {MAX_APPROVALS}"),
        ));
    }
    repos::update(
        &state.db,
        access.repo.id,
        RepoPatch {
            description: request.description.as_deref(),
            visibility: request.visibility,
            rules: request.merge_checks,
        },
    )
    .await?
    .ok_or(AppError::NotFound)?;
    let access = repos::find(&state.db, &owner, &name, Some(auth.user.id))
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(detail(&state, access).await?))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}",
    operation_id = "delete_repo",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 204, description = "Repository and its git data deleted"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not the owner or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Delete)
        .await?
        .repo;
    let mut tx = state.db.begin().await?;
    if !repos::lock(&mut tx, repo.id).await? {
        return Err(AppError::NotFound);
    }
    state
        .repos
        .remove(&repo.owner, &repo.name, repo.id)
        .await
        .inspect_err(|err| tracing::error!(%err, repo = repo.id, owner = %repo.owner, name = %repo.name, "removing repository from disk failed"))?;
    repos::delete(&mut tx, repo.id).await?;
    tx.commit().await?;
    tracing::info!(repo = repo.id, owner = %repo.owner, name = %repo.name, "repository deleted");
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/members",
    tag = "repos",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "Everyone with a role through ownership, collaboration, the owning organization or a team, each at their highest role: owners first, then by name. The assignee picker offers these", body = Vec<Member>),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn members(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<Vec<Member>>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    Ok(Json(repos::members(&state.db, access.repo.id).await?))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/transfer",
    operation_id = "transfer_repo",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = TransferRequest,
    responses(
        (status = 200, description = "The repository under its new owner. Team grants are dropped; collaborators, issues, pull requests and hooks stay. Old URLs answer 404", body = RepoDetail),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not an owner of the repository, the target is another user or an organization where you are below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, or no user or organization is named owner", body = ErrorBody),
        (status = 409, description = "repo_exists: the target already has a repository by that name; or path_occupied: a folder with commits is already on the server's disk at the new path", body = ErrorBody),
        (status = 422, description = "invalid owner: the repository already belongs to it", body = ErrorBody),
    )
)]
pub async fn transfer(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<TransferRequest>,
) -> Result<Json<RepoDetail>, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Delete)
        .await?
        .repo;
    if request.owner == repo.owner {
        return Err(AppError::invalid(
            "owner",
            "the repository already belongs to it",
        ));
    }
    let new_owner = target(&state, &auth, &request.owner).await?;
    let mut tx = state.db.begin().await?;
    if !repos::lock(&mut tx, repo.id).await? {
        return Err(AppError::NotFound);
    }
    let moved = repos::transfer(&mut tx, repo.id, new_owner)
        .await?
        .ok_or(AppError::NotFound)?;
    state
        .repos
        .rename(&repo.owner, &repo.name, &moved.owner)
        .await
        .inspect_err(|err| tracing::error!(%err, repo = repo.id, from = %repo.owner, to = %moved.owner, "moving repository on disk failed"))?;
    if let Err(err) = tx.commit().await {
        if let Err(undo) = state
            .repos
            .rename(&moved.owner, &repo.name, &repo.owner)
            .await
        {
            tracing::error!(%undo, repo = repo.id, from = %moved.owner, to = %repo.owner, "transfer not recorded and the directory could not move back");
        }
        return Err(err.into());
    }
    tracing::info!(repo = repo.id, from = %repo.owner, to = %moved.owner, by = auth.user.id, "repository transferred");
    let access = repos::find(&state.db, &moved.owner, &moved.name, Some(auth.user.id))
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(detail(&state, access).await?))
}

async fn collaborator(
    state: &AppState,
    auth: &Auth,
    owner: &str,
    name: &str,
    username: &str,
) -> Result<(i64, i64), AppError> {
    let access = auth::repo(state, Some(auth), owner, name, Action::Manage).await?;
    if username.contains('\0') {
        return Err(AppError::NotFound);
    }
    let user = users::find_by_username(&state.db, username)
        .await?
        .ok_or(AppError::NotFound)?;
    if username == access.repo.owner {
        return Err(AppError::invalid(
            "username",
            "the owner's role cannot be changed",
        ));
    }
    let theirs = repos::find(&state.db, owner, name, Some(user.id))
        .await?
        .and_then(|target| target.role);
    if theirs > access.role {
        return Err(AppError::Forbidden);
    }
    Ok((access.repo.id, user.id))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/collaborators",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "People given a role on this repository directly, by name. Access through the owning organization or a team is not listed; members shows everyone", body = Vec<Member>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn collaborators(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<Vec<Member>>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage).await?;
    Ok(Json(repos::collaborators(&state.db, access.repo.id).await?))
}

#[utoipa::path(
    put,
    path = "/repos/{owner}/{name}/collaborators/{username}",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("username" = String, Path, description = "User to add or change"),
    ),
    request_body = CollaboratorRequest,
    responses(
        (status = 200, description = "The collaborator with the role", body = Member),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, the user's role is above yours, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the user", body = ErrorBody),
        (status = 422, description = "invalid: username is the owner, or role is owner", body = ErrorBody),
    )
)]
pub async fn set_collaborator(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, username)): Path<(String, String, String)>,
    Json(request): Json<CollaboratorRequest>,
) -> Result<Json<Member>, AppError> {
    let (repo_id, user_id) = collaborator(&state, &auth, &owner, &name, &username).await?;
    if request.role == Role::Owner {
        return Err(AppError::invalid(
            "role",
            "role must be reporter, developer or maintainer",
        ));
    }
    let member = repos::set_collaborator(&state.db, repo_id, user_id, request.role).await?;
    tracing::info!(
        repo = repo_id,
        user = user_id,
        role = request.role.as_str(),
        by = auth.user.id,
        "collaborator set"
    );
    Ok(Json(member))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/collaborators/{username}",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("username" = String, Path, description = "User to remove"),
    ),
    responses(
        (status = 204, description = "The user is no longer a collaborator"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, the user's role is above yours, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the user", body = ErrorBody),
        (status = 422, description = "invalid: username is the owner", body = ErrorBody),
    )
)]
pub async fn remove_collaborator(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, username)): Path<(String, String, String)>,
) -> Result<StatusCode, AppError> {
    let (repo_id, user_id) = collaborator(&state, &auth, &owner, &name, &username).await?;
    if repos::remove_collaborator(&state.db, repo_id, user_id).await? {
        tracing::info!(
            repo = repo_id,
            user = user_id,
            by = auth.user.id,
            "collaborator removed"
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::{TestApp, unknown};

    fn names(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|repo| repo["name"].as_str().unwrap())
            .collect()
    }

    async fn collaborate(app: &TestApp, repo: &Value, username: &str, role: &str) {
        sqlx::query(
            "insert into collaborators (repo_id, user_id, role) \
             select $1, id, $3 from owners where name = $2",
        )
        .bind(repo["id"].as_i64().unwrap())
        .bind(username)
        .bind(role)
        .execute(&app.state.db)
        .await
        .unwrap();
    }

    #[sqlx::test]
    async fn create_makes_a_private_empty_bare_repo(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app
            .post("/repos")
            .cookie(&cookie)
            .json(json!({ "name": "kibotos", "description": "forge" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        assert_eq!(reply.json["owner"], "alice");
        assert_eq!(reply.json["name"], "kibotos");
        assert_eq!(reply.json["description"], "forge");
        assert_eq!(reply.json["visibility"], "private");
        assert_eq!(reply.json["default_branch"], "main");
        assert_eq!(reply.json["empty"], true);
        assert_eq!(reply.json["role"], "owner");

        let path = app.dir.path().join("repos/alice/kibotos.git");
        let repo = git2::Repository::open_bare(&path).unwrap();
        assert_eq!(
            repo.find_reference("HEAD")
                .unwrap()
                .symbolic_target()
                .unwrap(),
            Some("refs/heads/main")
        );

        let shown = app.get("/repos/alice/kibotos").cookie(&cookie).send().await;
        assert_eq!(shown.status, StatusCode::OK);
        assert_eq!(shown.json, reply.json);
    }

    #[sqlx::test]
    async fn create_refusals(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        app.repo(&cookie, "kibotos", "public").await;
        let reply = app
            .post("/repos")
            .cookie(&cookie)
            .json(json!({ "name": "kibotos" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::CONFLICT, "repo_exists")
        );

        for (body, field) in [
            (json!({ "name": "../etc" }), "name"),
            (json!({ "name": "x.git" }), "name"),
            (json!({ "name": "Upper" }), "name"),
            (json!({ "name": "" }), "name"),
            (
                json!({ "name": "ok", "description": "x".repeat(501) }),
                "description",
            ),
            (
                json!({ "name": "ok", "description": "a\0b" }),
                "description",
            ),
        ] {
            let reply = app
                .post("/repos")
                .cookie(&cookie)
                .json(body.clone())
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
                "{body}"
            );
        }
        let reply = app
            .post("/repos")
            .cookie(&cookie)
            .json(json!({ "name": "ok", "visibility": "secret" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "visibility")
        );
        let entries = std::fs::read_dir(app.dir.path().join("repos/alice")).unwrap();
        assert_eq!(entries.count(), 1, "refused creates never touch disk");
    }

    #[sqlx::test]
    async fn create_needs_a_writer(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app.post("/repos").json(json!({ "name": "x" })).send().await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        for scopes in [&["repo:read"][..], &["admin"]] {
            app.make_admin("alice").await;
            let token = app.token(&cookie, scopes).await;
            let reply = app
                .post("/repos")
                .bearer(&token)
                .json(json!({ "name": "x" }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{scopes:?}"
            );
        }
        let token = app.token(&cookie, &["repo:write"]).await;
        let reply = app
            .post("/repos")
            .bearer(&token)
            .json(json!({ "name": "x" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);
    }

    #[sqlx::test]
    async fn a_json_array_does_not_create_a_repo_by_position(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app
            .post("/repos")
            .cookie(&cookie)
            .raw(r#"["arrayrepo", null, "made from an array", null]"#)
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            "{reply:?}"
        );
        let shown = app
            .get("/repos/alice/arrayrepo")
            .cookie(&cookie)
            .send()
            .await;
        assert_eq!(shown.status, StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    async fn create_reuses_an_empty_orphan_dir(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        app.state
            .repos
            .init_bare("alice", "kibotos", 999)
            .await
            .unwrap();
        let reply = app.repo(&cookie, "kibotos", "private").await;
        assert_eq!(reply["empty"], true);
    }

    #[sqlx::test]
    async fn create_refuses_an_orphan_with_refs_and_keeps_no_row(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let path = app
            .state
            .repos
            .init_bare("alice", "kibotos", 999)
            .await
            .unwrap();
        let repo = git2::Repository::open_bare(&path).unwrap();
        let tree = repo
            .find_tree(repo.treebuilder(None).unwrap().write().unwrap())
            .unwrap();
        let who = git2::Signature::now("A", "a@b").unwrap();
        repo.commit(Some("refs/heads/main"), &who, &who, "x", &tree, &[])
            .unwrap();

        let reply = app
            .post("/repos")
            .cookie(&cookie)
            .json(json!({ "name": "kibotos" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::CONFLICT, "path_occupied")
        );
        let shown = app.get("/repos/alice/kibotos").cookie(&cookie).send().await;
        assert_eq!(shown.status, StatusCode::NOT_FOUND, "the row rolled back");
        assert!(path.join("refs").exists(), "the orphan is kept");
    }

    #[sqlx::test]
    async fn private_repos_are_hidden_from_outsiders(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "secret", "private").await;

        let missing = app.get("/repos/alice/nope").send().await;
        for reply in [
            app.get("/repos/alice/secret").send().await,
            app.get("/repos/alice/secret").cookie(&bob).send().await,
            app.get("/repos/alice/a%00b").send().await,
            app.get("/repos/a%00b/secret").send().await,
        ] {
            assert_eq!(reply.status, StatusCode::NOT_FOUND);
            assert_eq!(reply.json, missing.json, "same body as a missing repo");
        }
        for call in [
            app.patch("/repos/alice/secret")
                .json(json!({ "description": "x" })),
            app.delete("/repos/alice/secret"),
        ] {
            assert_eq!(call.cookie(&bob).send().await.status, StatusCode::NOT_FOUND);
        }
    }

    #[sqlx::test]
    async fn public_repos_are_readable_by_anyone_and_writable_by_none(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "open", "public").await;

        let reply = app.get("/repos/alice/open").send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json["role"], Value::Null);
        let reply = app.get("/repos/alice/open").cookie(&bob).send().await;
        assert_eq!(reply.json["role"], Value::Null);

        let reply = app
            .patch("/repos/alice/open")
            .cookie(&bob)
            .json(json!({ "description": "mine now" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::FORBIDDEN, "forbidden")
        );
        let reply = app.delete("/repos/alice/open").cookie(&bob).send().await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        let reply = app.delete("/repos/alice/open").send().await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test]
    async fn roles_gate_update_and_delete(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let repo = app.repo(&alice, "kibotos", "private").await;
        let mut cookies = Vec::new();
        for (user, role) in [
            ("rita", "reporter"),
            ("dev", "developer"),
            ("max", "maintainer"),
            ("olga", "owner"),
        ] {
            let cookie = app.signup(user).await;
            collaborate(&app, &repo, user, role).await;
            cookies.push((role, cookie));
        }
        for (role, cookie) in &cookies {
            let shown = app.get("/repos/alice/kibotos").cookie(cookie).send().await;
            assert_eq!(shown.status, StatusCode::OK, "{role} reads");
            assert_eq!(shown.json["role"], *role);

            let patched = app
                .patch("/repos/alice/kibotos")
                .cookie(cookie)
                .json(json!({ "description": format!("by {role}") }))
                .send()
                .await;
            let may_manage = matches!(*role, "maintainer" | "owner");
            assert_eq!(
                patched.status,
                if may_manage {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
                "{role} patches"
            );
        }
        let (_, maintainer) = &cookies[2];
        let reply = app
            .delete("/repos/alice/kibotos")
            .cookie(maintainer)
            .send()
            .await;
        assert_eq!(
            reply.status,
            StatusCode::FORBIDDEN,
            "maintainer cannot delete"
        );
        let (_, owner) = &cookies[3];
        let reply = app
            .delete("/repos/alice/kibotos")
            .cookie(owner)
            .send()
            .await;
        assert_eq!(
            reply.status,
            StatusCode::NO_CONTENT,
            "owner collaborator deletes"
        );
    }

    #[sqlx::test]
    async fn site_admins_own_every_repo(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let root = app.signup("root").await;
        app.make_admin("root").await;
        app.repo(&alice, "secret", "private").await;
        let reply = app.get("/repos/alice/secret").cookie(&root).send().await;
        assert_eq!(
            (reply.status, &reply.json["role"]),
            (StatusCode::OK, &json!("owner"))
        );
        let reply = app.delete("/repos/alice/secret").cookie(&root).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }

    #[sqlx::test]
    async fn update_description_and_visibility(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let created = app.repo(&alice, "kibotos", "private").await;
        let reply = app
            .patch("/repos/alice/kibotos")
            .cookie(&alice)
            .json(json!({ "description": "forge", "visibility": "public" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json["description"], "forge");
        assert_eq!(reply.json["visibility"], "public");
        assert_eq!(reply.json["role"], "owner");
        assert_ne!(reply.json["updated_at"], created["updated_at"]);
        assert_eq!(
            app.get("/repos/alice/kibotos").send().await.status,
            StatusCode::OK
        );

        for description in ["x".repeat(501), "a\0b".to_owned()] {
            let reply = app
                .patch("/repos/alice/kibotos")
                .cookie(&alice)
                .json(json!({ "description": description }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "description"),
                "{description:?}"
            );
        }
        let reply = app
            .patch("/repos/alice/missing")
            .cookie(&alice)
            .json(json!({}))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    async fn maintainers_set_merge_checks(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let created = app.repo(&alice, "kibotos", "public").await;
        assert_eq!(
            created["merge_checks"],
            json!({ "required_approvals": 0, "resolved_tasks": false, "no_needs_work": false, "passing_ci": false })
        );
        assert_eq!(created["open_pulls"], 0);
        let checks = json!({ "required_approvals": 2, "resolved_tasks": true, "no_needs_work": true, "passing_ci": true });
        let reply = app
            .patch("/repos/alice/kibotos")
            .cookie(&alice)
            .json(json!({ "merge_checks": checks }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["merge_checks"], checks);
        let kept = app
            .patch("/repos/alice/kibotos")
            .cookie(&alice)
            .json(json!({ "description": "forge" }))
            .send()
            .await;
        assert_eq!(
            kept.json["merge_checks"], checks,
            "absent merge_checks are kept"
        );

        let too_many =
            json!({ "required_approvals": 6, "resolved_tasks": false, "no_needs_work": false });
        let reply = app
            .patch("/repos/alice/kibotos")
            .cookie(&alice)
            .json(json!({ "merge_checks": too_many }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "merge_checks")
        );
        let before_ci =
            json!({ "required_approvals": 1, "resolved_tasks": false, "no_needs_work": false });
        let reply = app
            .patch("/repos/alice/kibotos")
            .cookie(&alice)
            .json(json!({ "merge_checks": before_ci }))
            .send()
            .await;
        assert_eq!(
            reply.json["merge_checks"]["passing_ci"], false,
            "a phase 6 client's merge_checks turn passing_ci off"
        );
        let partial = app
            .patch("/repos/alice/kibotos")
            .cookie(&alice)
            .json(json!({ "merge_checks": { "required_approvals": 1 } }))
            .send()
            .await;
        assert_eq!(
            (partial.status, partial.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "merge_checks")
        );
        let reply = app
            .patch("/repos/alice/kibotos")
            .cookie(&bob)
            .json(json!({ "merge_checks": checks }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }

    #[sqlx::test]
    async fn delete_removes_row_and_disk_and_frees_the_name(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        let path = app.dir.path().join("repos/alice/kibotos.git");
        assert!(path.exists());

        let reply = app
            .delete("/repos/alice/kibotos")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_dir(app.dir.path().join("repos/alice"))
                .unwrap()
                .count(),
            0,
            "no trash left behind"
        );
        assert_eq!(
            app.get("/repos/alice/kibotos")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.delete("/repos/alice/kibotos")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        let again = app.repo(&alice, "kibotos", "private").await;
        assert_eq!(again["empty"], true);
    }

    #[sqlx::test]
    async fn delete_converges_after_a_crash_left_the_row_without_a_dir(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        std::fs::remove_dir_all(app.dir.path().join("repos/alice/kibotos.git")).unwrap();

        let reply = app.get("/repos/alice/kibotos").cookie(&alice).send().await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::NOT_FOUND, "not_found"),
            "readers see a half-deleted repo as gone"
        );
        let reply = app
            .delete("/repos/alice/kibotos")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(
            app.get("/repos/alice/kibotos")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test]
    async fn tokens_follow_their_scopes_on_repos(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        let read = app.token(&alice, &["repo:read"]).await;
        let write = app.token(&alice, &["repo:write"]).await;

        assert_eq!(
            app.get("/repos/alice/kibotos")
                .bearer(&read)
                .send()
                .await
                .status,
            StatusCode::OK
        );
        let reply = app
            .patch("/repos/alice/kibotos")
            .bearer(&read)
            .json(json!({ "description": "x" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        assert_eq!(
            app.delete("/repos/alice/kibotos")
                .bearer(&read)
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        let reply = app
            .patch("/repos/alice/kibotos")
            .bearer(&write)
            .json(json!({ "description": "x" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            app.delete("/repos/alice/kibotos")
                .bearer(&write)
                .send()
                .await
                .status,
            StatusCode::NO_CONTENT
        );
    }

    #[sqlx::test]
    async fn listing_mine_and_visible(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "a-private", "private").await;
        app.repo(&alice, "a-public", "public").await;
        let shared = app.repo(&bob, "b-shared", "private").await;
        app.repo(&bob, "b-hidden", "private").await;
        collaborate(&app, &shared, "alice", "reporter").await;

        let mine = app.get("/user/repos").cookie(&alice).send().await;
        assert_eq!(mine.status, StatusCode::OK);
        assert_eq!(names(&mine.json), ["b-shared", "a-public", "a-private"]);
        assert!(mine.json[0].get("role").is_none());

        let visible = app.get("/repos").cookie(&alice).send().await;
        assert_eq!(names(&visible.json), ["b-shared", "a-public", "a-private"]);
        let anonymous = app.get("/repos").send().await;
        assert_eq!(names(&anonymous.json), ["a-public"]);
        assert_eq!(app.get("/repos?page=2").send().await.json, json!([]));

        let read = app.token(&alice, &["repo:read"]).await;
        assert_eq!(
            app.get("/user/repos").bearer(&read).send().await.status,
            StatusCode::OK
        );
        let visible = app.get("/repos").bearer(&read).send().await;
        assert_eq!(names(&visible.json), ["b-shared", "a-public", "a-private"]);
        assert_eq!(
            app.get("/user/repos").send().await.status,
            StatusCode::UNAUTHORIZED
        );
        app.make_admin("alice").await;
        let admin_only = app.token(&alice, &["admin"]).await;
        for route in ["/user/repos", "/repos"] {
            let reply = app.get(route).bearer(&admin_only).send().await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{route}"
            );
        }
        let reply = app.get("/user/repos?page=-1").cookie(&alice).send().await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "page")
        );
    }

    #[sqlx::test]
    async fn listing_narrows_to_one_owner(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "a-public", "public").await;
        app.repo(&alice, "a-private", "private").await;
        app.repo(&bob, "b-public", "public").await;

        let anonymous = app.get("/repos?owner=alice").send().await;
        assert_eq!(names(&anonymous.json), ["a-public"]);
        let own = app.get("/repos?owner=alice").cookie(&alice).send().await;
        assert_eq!(names(&own.json), ["a-private", "a-public"]);
        assert_eq!(app.get("/repos?owner=nobody").send().await.json, json!([]));
        let reply = app.get("/repos?owner=a%00b").send().await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "owner")
        );
    }

    #[sqlx::test]
    async fn maintainers_manage_collaborators(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let max = app.signup("max").await;
        let dave = app.signup("dave").await;
        let repo = app.repo(&alice, "kibotos", "private").await;
        let put = |cookie: &str, user: &str, role: &str| {
            app.put(&format!("/repos/alice/kibotos/collaborators/{user}"))
                .cookie(cookie)
                .json(json!({ "role": role }))
        };

        let added = put(&alice, "bob", "reporter").send().await;
        assert_eq!(added.status, StatusCode::OK, "{added:?}");
        assert_eq!(
            added.json,
            json!({ "username": "bob", "display_name": "", "role": "reporter" })
        );
        let shown = app.get("/repos/alice/kibotos").cookie(&bob).send().await;
        assert_eq!(shown.json["role"], "reporter");
        put(&alice, "max", "maintainer").send().await;
        let promoted = put(&max, "bob", "developer").send().await;
        assert_eq!(promoted.json["role"], "developer");

        let members = app
            .get("/repos/alice/kibotos/members")
            .cookie(&bob)
            .send()
            .await;
        assert_eq!(members.status, StatusCode::OK);
        assert_eq!(
            members.json,
            json!([
                { "username": "alice", "display_name": "", "role": "owner" },
                { "username": "bob", "display_name": "", "role": "developer" },
                { "username": "max", "display_name": "", "role": "maintainer" },
            ])
        );

        for (cookie, user, role, status, field) in [
            (
                &alice,
                "alice",
                "developer",
                StatusCode::UNPROCESSABLE_ENTITY,
                "username",
            ),
            (
                &alice,
                "bob",
                "owner",
                StatusCode::UNPROCESSABLE_ENTITY,
                "role",
            ),
            (&alice, "nobody", "developer", StatusCode::NOT_FOUND, ""),
            (&bob, "dave", "reporter", StatusCode::FORBIDDEN, ""),
            (&dave, "dave", "reporter", StatusCode::NOT_FOUND, ""),
        ] {
            let reply = put(cookie, user, role).send().await;
            assert_eq!(
                (reply.status, reply.field()),
                (status, field),
                "{user} {role}"
            );
        }
        let reply = app
            .put("/repos/alice/kibotos/collaborators/bob")
            .json(json!({ "role": "reporter" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        let reply = app
            .put("/repos/alice/kibotos/collaborators/bob")
            .cookie(&alice)
            .json(json!({ "role": "admin" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "role")
        );

        collaborate(&app, &repo, "dave", "owner").await;
        let reply = put(&max, "dave", "reporter").send().await;
        assert_eq!(
            reply.status,
            StatusCode::FORBIDDEN,
            "no one acts above their role"
        );
        assert_eq!(
            app.delete("/repos/alice/kibotos/collaborators/dave")
                .cookie(&max)
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );

        let path = "/repos/alice/kibotos/collaborators/bob";
        assert_eq!(
            app.delete(path).send().await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.delete(path).cookie(&bob).send().await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.delete(path).cookie(&max).send().await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.delete(path).cookie(&max).send().await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.get("/repos/alice/kibotos")
                .cookie(&bob)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.delete("/repos/alice/kibotos/collaborators/alice")
                .cookie(&alice)
                .send()
                .await
                .field(),
            "username"
        );
        assert_eq!(
            app.delete("/repos/alice/kibotos/collaborators/a%00b")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test]
    async fn collaborators_lists_direct_grants_only(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.signup("bob").await;
        let carol = app.signup("carol").await;
        org(&app, &alice, "acme").await;
        app.post("/orgs/acme/teams")
            .cookie(&alice)
            .json(json!({ "name": "devs" }))
            .send()
            .await;
        app.put("/orgs/acme/teams/devs/members/carol")
            .cookie(&alice)
            .send()
            .await;
        app.post("/repos")
            .cookie(&alice)
            .json(json!({ "name": "app", "owner": "acme" }))
            .send()
            .await;
        app.put("/orgs/acme/teams/devs/repos/app")
            .cookie(&alice)
            .json(json!({ "role": "developer" }))
            .send()
            .await;
        app.put("/repos/acme/app/collaborators/bob")
            .cookie(&alice)
            .json(json!({ "role": "reporter" }))
            .send()
            .await;

        let path = "/repos/acme/app/collaborators";
        let listed = app.get(path).cookie(&alice).send().await;
        assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
        assert_eq!(
            listed.json,
            json!([{ "username": "bob", "display_name": "", "role": "reporter" }])
        );
        let members = app
            .get("/repos/acme/app/members")
            .cookie(&alice)
            .send()
            .await;
        let usernames: Vec<_> = members
            .json
            .as_array()
            .unwrap()
            .iter()
            .map(|member| member["username"].as_str().unwrap())
            .collect();
        assert_eq!(usernames, ["alice", "bob", "carol"]);

        assert_eq!(
            app.get(path).cookie(&carol).send().await.status,
            StatusCode::FORBIDDEN,
            "a team developer can't manage collaborators"
        );
        assert_eq!(app.get(path).send().await.status, StatusCode::UNAUTHORIZED);
    }

    async fn org(app: &TestApp, cookie: &str, name: &str) {
        let reply = app
            .post("/orgs")
            .cookie(cookie)
            .json(json!({ "name": name }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
    }

    async fn member(app: &TestApp, owner: &str, org: &str, user: &str, role: &str) {
        let reply = app
            .put(&format!("/orgs/{org}/members/{user}"))
            .cookie(owner)
            .json(json!({ "role": role }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }

    #[sqlx::test]
    async fn org_maintainers_create_repos_in_the_org(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let dave = app.signup("dave").await;
        org(&app, &alice, "acme").await;
        member(&app, &alice, "acme", "bob", "maintainer").await;
        member(&app, &alice, "acme", "dave", "developer").await;
        let create = |cookie: &str, owner: &str, name: &str| {
            app.post("/repos")
                .cookie(cookie)
                .json(json!({ "name": name, "owner": owner }))
        };
        let made = create(&bob, "acme", "app").send().await;
        assert_eq!(made.status, StatusCode::CREATED, "{made:?}");
        assert_eq!(
            (&made.json["owner"], &made.json["role"]),
            (&json!("acme"), &json!("maintainer"))
        );
        assert!(app.dir.path().join("repos/acme/app.git").is_dir());
        let shown = app.get("/repos/acme/app").cookie(&dave).send().await;
        assert_eq!(
            shown.json["role"], "developer",
            "org roles reach every org repo"
        );
        for (cookie, owner, status) in [
            (&dave, "acme", StatusCode::FORBIDDEN),
            (&bob, "alice", StatusCode::FORBIDDEN),
            (&bob, "nobody", StatusCode::NOT_FOUND),
            (&bob, "a\0b", StatusCode::NOT_FOUND),
        ] {
            assert_eq!(
                create(cookie, owner, "web").send().await.status,
                status,
                "{owner}"
            );
        }
        let own = create(&bob, "bob", "mine").send().await;
        assert_eq!(
            (own.status, &own.json["owner"]),
            (StatusCode::CREATED, &json!("bob"))
        );
        let names: Vec<String> = app
            .get("/repos?owner=acme")
            .cookie(&dave)
            .send()
            .await
            .json
            .as_array()
            .unwrap()
            .iter()
            .map(|repo| repo["name"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(names, ["app"]);
    }

    #[sqlx::test]
    async fn owners_transfer_repos_to_orgs_they_maintain(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let carol = app.signup("carol").await;
        org(&app, &alice, "acme").await;
        org(&app, &bob, "other").await;
        app.post("/orgs/acme/teams")
            .cookie(&alice)
            .json(json!({ "name": "devs" }))
            .send()
            .await;
        app.put("/orgs/acme/teams/devs/members/carol")
            .cookie(&alice)
            .send()
            .await;
        app.post("/repos")
            .cookie(&alice)
            .json(json!({ "name": "app", "owner": "acme" }))
            .send()
            .await;
        app.put("/orgs/acme/teams/devs/repos/app")
            .cookie(&alice)
            .json(json!({ "role": "developer" }))
            .send()
            .await;
        app.put("/repos/acme/app/collaborators/bob")
            .cookie(&alice)
            .json(json!({ "role": "reporter" }))
            .send()
            .await;
        app.commit("acme", "app", "main", &[("README.md", b"hi")]);
        let transfer = |cookie: &str, from: &str, to: &str| {
            app.post(&format!("/repos/{from}/transfer"))
                .cookie(cookie)
                .json(json!({ "owner": to }))
        };

        assert_eq!(
            transfer(&bob, "acme/app", "bob").send().await.status,
            StatusCode::FORBIDDEN,
            "a reporter may not transfer"
        );
        assert_eq!(
            transfer(&carol, "acme/app", "carol").send().await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            transfer(&alice, "acme/app", "other").send().await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            transfer(&alice, "acme/app", "bob").send().await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            transfer(&alice, "acme/app", "nobody").send().await.status,
            StatusCode::NOT_FOUND
        );
        let same = transfer(&alice, "acme/app", "acme").send().await;
        assert_eq!(
            (same.status, same.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "owner")
        );

        let moved = transfer(&alice, "acme/app", "alice").send().await;
        assert_eq!(moved.status, StatusCode::OK, "{moved:?}");
        assert_eq!(
            (
                &moved.json["owner"],
                &moved.json["role"],
                &moved.json["empty"]
            ),
            (&json!("alice"), &json!("owner"), &json!(false))
        );
        assert!(!app.dir.path().join("repos/acme/app.git").exists());
        assert!(app.dir.path().join("repos/alice/app.git").is_dir());
        assert_eq!(
            app.get("/repos/acme/app")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND,
            "no redirects"
        );
        assert_eq!(
            app.get("/repos/alice/app")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND,
            "team grants are dropped"
        );
        assert_eq!(
            app.get("/repos/alice/app").cookie(&bob).send().await.json["role"],
            "reporter",
            "collaborators stay"
        );
        let team = app.get("/orgs/acme/teams/devs").cookie(&alice).send().await;
        assert_eq!(team.json["repos"], json!([]));

        app.post("/repos")
            .cookie(&alice)
            .json(json!({ "name": "app", "owner": "acme" }))
            .send()
            .await;
        let taken = transfer(&alice, "alice/app", "acme").send().await;
        assert_eq!(
            (taken.status, taken.code()),
            (StatusCode::CONFLICT, "repo_exists")
        );
        assert!(
            app.dir.path().join("repos/alice/app.git").is_dir(),
            "a refused transfer leaves the disk alone"
        );
    }

    #[sqlx::test]
    async fn one_team_grant_opens_every_entry_point_and_its_removal_closes_them(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let carol = app.signup("carol").await;
        org(&app, &alice, "acme").await;
        app.post("/repos")
            .cookie(&alice)
            .json(json!({ "name": "app", "owner": "acme" }))
            .send()
            .await;
        app.post("/orgs/acme/teams")
            .cookie(&alice)
            .json(json!({ "name": "devs" }))
            .send()
            .await;
        app.put("/orgs/acme/teams/devs/members/carol")
            .cookie(&alice)
            .send()
            .await;
        app.post("/repos/acme/app/issues")
            .cookie(&alice)
            .json(json!({ "title": "zebra report" }))
            .send()
            .await;
        let grant = app
            .put("/orgs/acme/teams/devs/repos/app")
            .cookie(&alice)
            .json(json!({ "role": "developer" }))
            .send()
            .await;
        assert_eq!(grant.status, StatusCode::OK);

        let repo_names = |reply: Value| -> Vec<String> {
            reply
                .as_array()
                .unwrap()
                .iter()
                .map(|repo| repo["name"].as_str().unwrap().to_owned())
                .collect()
        };
        let reviewers = json!({
            "source": { "kind": "any" },
            "target": { "kind": "branch", "value": "main" },
            "reviewers": ["carol"],
            "required_approvals": 1,
        });
        let conditions = || async {
            let mut conn = app.state.db.acquire().await.unwrap();
            let (id,): (i64,) = sqlx::query_as("select r.id from repos r join owners o on o.id = r.owner_id where o.name = 'acme' and r.name = 'app'")
                .fetch_one(&mut *conn).await.unwrap();
            kibotos_db::default_reviewers::conditions(&mut conn, id)
                .await
                .unwrap()
                .into_iter()
                .flat_map(|condition| condition.reviewers)
                .collect::<Vec<_>>()
        };

        assert_eq!(
            app.get("/repos/acme/app").cookie(&carol).send().await.json["role"],
            "developer"
        );
        let opened = app
            .post("/repos/acme/app/issues")
            .cookie(&carol)
            .json(json!({ "title": "by carol" }))
            .send()
            .await;
        assert_eq!(opened.status, StatusCode::CREATED);
        assert_eq!(
            repo_names(app.get("/repos").cookie(&carol).send().await.json),
            ["app"]
        );
        assert_eq!(
            repo_names(app.get("/user/repos").cookie(&carol).send().await.json),
            ["app"]
        );
        let assigned = app
            .post("/repos/acme/app/issues")
            .cookie(&alice)
            .json(json!({ "title": "for carol", "assignees": ["carol"] }))
            .send()
            .await;
        assert_eq!(assigned.status, StatusCode::CREATED, "{assigned:?}");
        let condition = app
            .post("/repos/acme/app/default-reviewers")
            .cookie(&alice)
            .json(reviewers.clone())
            .send()
            .await;
        assert_eq!(condition.status, StatusCode::CREATED, "{condition:?}");
        assert_eq!(conditions().await, ["carol"]);
        let members = app
            .get("/repos/acme/app/members")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(
            members.json,
            json!([
                { "username": "alice", "display_name": "", "role": "owner" },
                { "username": "carol", "display_name": "", "role": "developer" },
            ])
        );
        assert_eq!(
            app.get("/search?q=zebra&type=issues")
                .cookie(&carol)
                .send()
                .await
                .json["counts"]["issues"],
            1
        );

        let revoked = app
            .delete("/orgs/acme/teams/devs/repos/app")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(revoked.status, StatusCode::NO_CONTENT);
        assert_eq!(
            app.get("/repos/acme/app")
                .cookie(&carol)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
        let refused = app
            .post("/repos/acme/app/issues")
            .cookie(&carol)
            .json(json!({ "title": "again" }))
            .send()
            .await;
        assert_eq!(refused.status, StatusCode::NOT_FOUND);
        assert_eq!(
            repo_names(app.get("/repos").cookie(&carol).send().await.json),
            Vec::<String>::new()
        );
        assert_eq!(
            repo_names(app.get("/user/repos").cookie(&carol).send().await.json),
            Vec::<String>::new()
        );
        let unassignable = app
            .post("/repos/acme/app/issues")
            .cookie(&alice)
            .json(json!({ "title": "x", "assignees": ["carol"] }))
            .send()
            .await;
        assert_eq!(
            (unassignable.status, unassignable.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "assignees")
        );
        let no_reviewer = app
            .post("/repos/acme/app/default-reviewers")
            .cookie(&alice)
            .json(reviewers)
            .send()
            .await;
        assert_eq!(no_reviewer.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(conditions().await, Vec::<String>::new());
        let members = app
            .get("/repos/acme/app/members")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(members.json.as_array().unwrap().len(), 1);
        assert_eq!(
            app.get("/search?q=zebra&type=issues")
                .cookie(&carol)
                .send()
                .await
                .json["counts"]["issues"],
            0
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        for (call, body, field) in [
            (
                app.post("/repos"),
                json!({ "name": "other", "private": true }),
                "private",
            ),
            (
                app.patch("/repos/alice/kibotos"),
                json!({ "required_approvals": 2 }),
                "required_approvals",
            ),
            (
                app.patch("/repos/alice/kibotos"),
                json!({ "merge_checks": { "required_approvals": 2, "resolved_tasks": true, "no_needs_work": true, "passing_cl": true } }),
                "merge_checks.passing_cl",
            ),
            (
                app.post("/repos/alice/kibotos/transfer"),
                json!({ "owner": "alice", "new_name": "renamed" }),
                "new_name",
            ),
            (
                app.put("/repos/alice/kibotos/collaborators/bob"),
                json!({ "role": "reporter", "permission": "read" }),
                "permission",
            ),
        ] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
        let repo = app.get("/repos/alice/kibotos").cookie(&alice).send().await;
        assert_eq!(repo.json["merge_checks"]["required_approvals"], 0);
    }
}
