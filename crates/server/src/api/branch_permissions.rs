use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Action, Matcher, Restriction};
use kibotos_db::branch_permissions::{self, BranchPermission, NewPermission, PermissionPatch};
use kibotos_db::repos;
use kibotos_git::Rev;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{Json, Path, Query, users};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};

const MAX_RULES: i64 = 100;
const MAX_EXEMPT: usize = 50;
const PREVIEW: usize = 100;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestrictionRequest {
    matcher: Matcher,
    kind: Restriction,
    /// Usernames who can read the repository, at most 50
    #[serde(default)]
    exempt: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestrictionUpdateRequest {
    #[serde(default)]
    matcher: Option<Matcher>,
    #[serde(default)]
    kind: Option<Restriction>,
    /// Replaces the exempt set
    #[serde(default)]
    exempt: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestrictionOrder {
    /// Every restriction id of the repository, once, in the new order
    ids: Vec<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PreviewQuery {
    /// any, branch or pattern
    kind: Option<String>,
    /// The branch name or pattern; empty for any
    value: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MatcherPreview {
    branches: Vec<String>,
    tags: Vec<String>,
    /// More than 100 refs match
    more: bool,
}

pub(super) fn matcher(field: &'static str, kind: &str, value: &str) -> Result<Matcher, AppError> {
    let parsed =
        Matcher::parse(kind, value).map_err(|err| AppError::invalid(field, err.to_string()))?;
    if let Matcher::Branch(branch) = &parsed
        && Rev::parse(branch).is_none()
    {
        return Err(AppError::invalid(
            field,
            format!("{branch} is not a valid branch name"),
        ));
    }
    Ok(parsed)
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/branch-permissions",
    operation_id = "list_branch_permissions",
    tag = "branch-permissions",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "Restrictions in order; every one that matches a ref applies to everyone not exempt from it, owners and admins included", body = Vec<BranchPermission>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<Vec<BranchPermission>>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage).await?;
    let mut conn = state.db.acquire().await?;
    Ok(Json(
        branch_permissions::list(&mut conn, access.repo.id).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/branch-permissions",
    operation_id = "create_branch_permission",
    tag = "branch-permissions",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = RestrictionRequest,
    responses(
        (status = 201, description = "Restriction added last; pushes and merges honour it at once", body = BranchPermission),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 409, description = "restriction_exists: the same matcher and kind", body = ErrorBody),
        (status = 422, description = "invalid matcher (empty, whitespace or NUL, over 255 characters, not a branch name, or the repository has 100), or exempt (unknown, cannot read, over 50)", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<RestrictionRequest>,
) -> Result<(StatusCode, Json<BranchPermission>), AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let matcher = matcher("matcher", request.matcher.kind(), request.matcher.value())?;
    let mut tx = state.db.begin().await?;
    repos::lock(&mut tx, repo.id).await?;
    let exempt = users(
        &mut tx,
        repo.id,
        "exempt",
        &request.exempt.unwrap_or_default(),
        &[],
        MAX_EXEMPT,
    )
    .await?;
    if branch_permissions::count(&mut tx, repo.id).await? >= MAX_RULES {
        return Err(AppError::invalid(
            "matcher",
            format!("a repository takes at most {MAX_RULES} branch permissions"),
        ));
    }
    let ids: Vec<i64> = exempt.iter().map(|reader| reader.id).collect();
    let made = branch_permissions::create(
        &mut tx,
        repo.id,
        NewPermission {
            matcher: &matcher,
            kind: request.kind,
            exempt: &ids,
        },
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        restriction = made.id,
        by = auth.user.id,
        kind = made.kind.as_str(),
        "branch permission added"
    );
    Ok((StatusCode::CREATED, Json(made)))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/branch-permissions/{id}",
    operation_id = "update_branch_permission",
    tag = "branch-permissions",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Restriction id"),
    ),
    request_body = RestrictionUpdateRequest,
    responses(
        (status = 200, description = "Updated restriction; exempt, when sent, replaces the set", body = BranchPermission),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the restriction", body = ErrorBody),
        (status = 409, description = "restriction_exists: the same matcher and kind", body = ErrorBody),
        (status = 422, description = "invalid matcher or exempt", body = ErrorBody),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
    Json(request): Json<RestrictionUpdateRequest>,
) -> Result<Json<BranchPermission>, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let matcher = request
        .matcher
        .as_ref()
        .map(|value| matcher("matcher", value.kind(), value.value()))
        .transpose()?;
    let mut tx = state.db.begin().await?;
    repos::lock(&mut tx, repo.id).await?;
    let current = branch_permissions::get(&mut tx, repo.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let exempt = match &request.exempt {
        Some(names) => Some(
            users(
                &mut tx,
                repo.id,
                "exempt",
                names,
                &current.exempt,
                MAX_EXEMPT,
            )
            .await?
            .into_iter()
            .map(|reader| reader.id)
            .collect::<Vec<_>>(),
        ),
        None => None,
    };
    let changed = branch_permissions::update(
        &mut tx,
        repo.id,
        id,
        PermissionPatch {
            matcher: matcher.as_ref(),
            kind: request.kind,
            exempt: exempt.as_deref(),
        },
    )
    .await?
    .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        restriction = id,
        by = auth.user.id,
        "branch permission updated"
    );
    Ok(Json(changed))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/branch-permissions/{id}",
    operation_id = "delete_branch_permission",
    tag = "branch-permissions",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Restriction id"),
    ),
    responses(
        (status = 204, description = "Restriction removed"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the restriction", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<StatusCode, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let mut conn = state.db.acquire().await?;
    if !branch_permissions::delete(&mut conn, repo.id, id).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(
        repo = repo.id,
        restriction = id,
        by = auth.user.id,
        "branch permission removed"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/repos/{owner}/{name}/branch-permissions/order",
    operation_id = "reorder_branch_permissions",
    tag = "branch-permissions",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = RestrictionOrder,
    responses(
        (status = 200, description = "Restrictions in the new order, which decides the rule a refused push names", body = Vec<BranchPermission>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid ids: not exactly the current restriction ids", body = ErrorBody),
    )
)]
pub async fn reorder(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<RestrictionOrder>,
) -> Result<Json<Vec<BranchPermission>>, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let mut tx = state.db.begin().await?;
    repos::lock(&mut tx, repo.id).await?;
    let ordered = branch_permissions::reorder(&mut tx, repo.id, &request.ids)
        .await?
        .ok_or_else(|| {
            AppError::invalid(
                "ids",
                "ids must list every branch permission of this repository once",
            )
        })?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        by = auth.user.id,
        "branch permissions reordered"
    );
    Ok(Json(ordered))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/branch-permissions/preview",
    operation_id = "preview_branch_permission",
    tag = "branch-permissions",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        PreviewQuery,
    ),
    responses(
        (status = 200, description = "The first 100 branches, then tags, that the matcher catches, by name", body = MatcherPreview),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid matcher", body = ErrorBody),
    )
)]
pub async fn preview(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Query(query): Query<PreviewQuery>,
) -> Result<Json<MatcherPreview>, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let wanted = matcher(
        "matcher",
        query.kind.as_deref().unwrap_or_default(),
        query.value.as_deref().unwrap_or_default(),
    )?;
    let refs = state.repos.refs(&repo.owner, &repo.name).await?;
    let caught = |prefix: &str, refs: Vec<kibotos_git::Ref>| -> Vec<String> {
        refs.into_iter()
            .map(|found| found.name)
            .filter(|name| wanted.matches(&format!("{prefix}{name}")))
            .collect()
    };
    let mut branches = caught("refs/heads/", refs.branches);
    branches.sort();
    let tags = caught("refs/tags/", refs.tags);
    let more = branches.len() + tags.len() > PREVIEW;
    branches.truncate(PREVIEW);
    let tags = tags.into_iter().take(PREVIEW - branches.len()).collect();
    Ok(Json(MatcherPreview {
        branches,
        tags,
        more,
    }))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::pulls::tests::{PULLS, Team, feature, show, team};
    use super::super::testing::{Reply, unknown};

    const RULES: &str = "/repos/alice/kibotos/branch-permissions";

    fn refused(reply: &Reply, status: StatusCode, code: &str) {
        assert_eq!((reply.status, reply.code()), (status, code), "{reply:?}");
    }

    fn invalid(reply: &Reply, field: &str) {
        refused(reply, StatusCode::UNPROCESSABLE_ENTITY, "invalid");
        assert_eq!(reply.field(), field, "{reply:?}");
    }

    async fn add(team: &Team, body: Value) -> Reply {
        team.app
            .post(RULES)
            .cookie(&team.alice)
            .json(body)
            .send()
            .await
    }

    async fn added(team: &Team, body: Value) -> Value {
        let reply = add(team, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json
    }

    fn ids(list: &Value) -> Vec<i64> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|rule| rule["id"].as_i64().unwrap())
            .collect()
    }

    #[sqlx::test]
    async fn an_exempt_user_who_lost_read_access_stays_until_an_admin_drops_them(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let made = added(
            &team,
            json!({ "matcher": { "kind": "branch", "value": "main" }, "kind": "read_only", "exempt": ["carol"] }),
        )
        .await;
        let gone = app
            .delete("/repos/alice/kibotos/collaborators/carol")
            .cookie(&team.alice)
            .send()
            .await;
        assert_eq!(gone.status, StatusCode::NO_CONTENT, "{gone:?}");
        let listed = app.get(RULES).cookie(&team.alice).send().await;
        assert_eq!(listed.json[0]["exempt"], json!(["carol"]));

        let url = format!("{RULES}/{}", made["id"]);
        let patch = |body: Value| app.patch(&url).cookie(&team.alice).json(body).send();
        let kept = patch(json!({ "kind": "no_deletes", "exempt": ["carol"] })).await;
        assert_eq!(kept.status, StatusCode::OK, "{kept:?}");
        assert_eq!(
            (&kept.json["kind"], &kept.json["exempt"]),
            (&json!("no_deletes"), &json!(["carol"]))
        );
        let dropped = patch(json!({ "exempt": ["bob"] })).await;
        assert_eq!(dropped.json["exempt"], json!(["bob"]), "{dropped:?}");
        invalid(
            &patch(json!({ "exempt": ["bob", "carol"] })).await,
            "exempt",
        );
    }

    #[sqlx::test]
    async fn an_admin_adds_edits_orders_and_removes_restrictions(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let main = added(
            &team,
            json!({ "matcher": { "kind": "branch", "value": "main" }, "kind": "read_only", "exempt": ["carol", "bob", "carol"] }),
        )
        .await;
        assert_eq!(
            main["matcher"],
            json!({ "kind": "branch", "value": "main" })
        );
        assert_eq!(main["kind"], "read_only");
        assert_eq!(main["exempt"], json!(["bob", "carol"]));
        assert!(main["created_at"].is_string());
        let any = added(
            &team,
            json!({ "matcher": { "kind": "any" }, "kind": "no_deletes" }),
        )
        .await;
        assert_eq!(any["exempt"], json!([]));
        let release = added(
            &team,
            json!({ "matcher": { "kind": "pattern", "value": "release/*" }, "kind": "fast_forward_only" }),
        )
        .await;

        let listed = app.get(RULES).cookie(&team.alice).send().await;
        assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
        assert_eq!(
            ids(&listed.json),
            [
                main["id"].as_i64().unwrap(),
                any["id"].as_i64().unwrap(),
                release["id"].as_i64().unwrap()
            ]
        );

        let url = format!("{RULES}/{}", main["id"]);
        let patched = app
            .patch(&url)
            .cookie(&team.alice)
            .json(json!({ "kind": "pull_request_only", "exempt": ["bob"] }))
            .send()
            .await;
        assert_eq!(patched.status, StatusCode::OK, "{patched:?}");
        assert_eq!(
            (
                &patched.json["kind"],
                &patched.json["exempt"],
                &patched.json["matcher"]["value"]
            ),
            (&json!("pull_request_only"), &json!(["bob"]), &json!("main"))
        );
        let kept = app
            .patch(&url)
            .cookie(&team.alice)
            .json(json!({ "matcher": { "kind": "pattern", "value": "ma*" } }))
            .send()
            .await;
        assert_eq!(
            (&kept.json["matcher"], &kept.json["exempt"]),
            (
                &json!({ "kind": "pattern", "value": "ma*" }),
                &json!(["bob"])
            )
        );

        let order = [release["id"].clone(), main["id"].clone(), any["id"].clone()];
        let ordered = app
            .put(&format!("{RULES}/order"))
            .cookie(&team.alice)
            .json(json!({ "ids": order }))
            .send()
            .await;
        assert_eq!(ordered.status, StatusCode::OK, "{ordered:?}");
        assert_eq!(json!(ids(&ordered.json)), json!(order));

        let gone = app.delete(&url).cookie(&team.alice).send().await;
        assert_eq!(gone.status, StatusCode::NO_CONTENT, "{gone:?}");
        refused(
            &app.delete(&url).cookie(&team.alice).send().await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.patch(&url)
                .cookie(&team.alice)
                .json(json!({}))
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        let listed = app.get(RULES).cookie(&team.alice).send().await;
        assert_eq!(json!(ids(&listed.json)), json!([order[0], order[2]]));
    }

    #[sqlx::test]
    async fn only_maintainers_with_a_write_token_see_or_change_restrictions(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let made = added(
            &team,
            json!({ "matcher": { "kind": "any" }, "kind": "read_only" }),
        )
        .await;
        let one = format!("{RULES}/{}", made["id"]);
        let read_token = app.token(&team.alice, &["repo:read"]).await;
        let write_token = app.token(&team.alice, &["repo:write"]).await;
        let routes = [
            ("GET", RULES.to_owned(), Value::Null),
            (
                "PUT",
                format!("{RULES}/order"),
                json!({ "ids": [made["id"]] }),
            ),
            (
                "POST",
                RULES.to_owned(),
                json!({ "matcher": { "kind": "any" }, "kind": "no_deletes" }),
            ),
            ("PATCH", one.clone(), json!({})),
            ("GET", format!("{RULES}/preview?kind=any"), Value::Null),
            ("DELETE", one.clone(), Value::Null),
        ];
        for (method, url, body) in routes {
            let call = |who: Option<(&str, bool)>| {
                let mut call = match method {
                    "GET" => app.get(&url),
                    "POST" => app.post(&url),
                    "PATCH" => app.patch(&url),
                    "PUT" => app.put(&url),
                    _ => app.delete(&url),
                };
                if !body.is_null() {
                    call = call.json(body.clone());
                }
                match who {
                    Some((token, true)) => call.bearer(token).no_csrf(),
                    Some((cookie, false)) => call.cookie(cookie),
                    None => call,
                }
            };
            refused(
                &call(None).send().await,
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
            );
            refused(
                &call(Some((team.dave.as_str(), false))).send().await,
                StatusCode::NOT_FOUND,
                "not_found",
            );
            refused(
                &call(Some((team.bob.as_str(), false))).send().await,
                StatusCode::FORBIDDEN,
                "forbidden",
            );
            refused(
                &call(Some((team.carol.as_str(), false))).send().await,
                StatusCode::FORBIDDEN,
                "forbidden",
            );
            refused(
                &call(Some((read_token.as_str(), true))).send().await,
                StatusCode::FORBIDDEN,
                "forbidden",
            );
            let ok = call(Some((write_token.as_str(), true))).send().await;
            assert!(ok.status.is_success(), "{method} {url}: {ok:?}");
        }
        let other = app.signup("erin").await;
        app.repo(&other, "mine", "public").await;
        refused(
            &app.patch(&format!(
                "/repos/erin/mine/branch-permissions/{}",
                made["id"]
            ))
            .cookie(&other)
            .json(json!({}))
            .send()
            .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.get("/repos/alice/nope/branch-permissions")
                .cookie(&team.alice)
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
    }

    #[sqlx::test]
    async fn restrictions_are_refused_with_the_field_at_fault(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let body = |matcher: Value| json!({ "matcher": matcher, "kind": "read_only" });
        for matcher in [
            json!({ "kind": "branch", "value": "" }),
            json!({ "kind": "pattern", "value": "a b" }),
            json!({ "kind": "pattern", "value": "a\u{0}b" }),
            json!({ "kind": "pattern", "value": "a".repeat(256) }),
            json!({ "kind": "branch", "value": "a..b" }),
            json!({ "kind": "branch", "value": "x.lock" }),
        ] {
            invalid(&add(&team, body(matcher)).await, "matcher");
        }
        for (bad, field) in [
            (
                json!({ "matcher": { "kind": "glob", "value": "x" }, "kind": "read_only" }),
                "matcher.kind",
            ),
            (
                json!({ "matcher": { "kind": "any" }, "kind": "no_rewrites" }),
                "kind",
            ),
            (
                json!({ "matcher": { "kind": "branch" }, "kind": "read_only" }),
                "matcher",
            ),
        ] {
            invalid(&add(&team, bad).await, field);
        }
        let exempt = |names: Vec<String>| json!({ "matcher": { "kind": "any" }, "kind": "read_only", "exempt": names });
        invalid(&add(&team, exempt(vec!["dave".into()])).await, "exempt");
        invalid(&add(&team, exempt(vec!["nobody".into()])).await, "exempt");
        invalid(
            &add(&team, exempt((0..51).map(|n| format!("u{n}")).collect())).await,
            "exempt",
        );
        let made = added(&team, body(json!({ "kind": "branch", "value": "main" }))).await;
        refused(
            &add(&team, body(json!({ "kind": "branch", "value": "main" }))).await,
            StatusCode::CONFLICT,
            "restriction_exists",
        );
        let other = added(&team, body(json!({ "kind": "pattern", "value": "main" }))).await;
        let url = format!("{RULES}/{}", other["id"]);
        let patch = |body: Value| app.patch(&url).cookie(&team.alice).json(body).send();
        refused(
            &patch(json!({ "matcher": { "kind": "branch", "value": "main" } })).await,
            StatusCode::CONFLICT,
            "restriction_exists",
        );
        invalid(
            &patch(json!({ "matcher": { "kind": "pattern", "value": " " } })).await,
            "matcher",
        );
        invalid(&patch(json!({ "exempt": ["dave"] })).await, "exempt");

        let order = |ids: Value| {
            app.put(&format!("{RULES}/order"))
                .cookie(&team.alice)
                .json(json!({ "ids": ids }))
                .send()
        };
        for ids in [
            json!([made["id"]]),
            json!([made["id"], made["id"]]),
            json!([made["id"], other["id"], 0]),
        ] {
            invalid(&order(ids).await, "ids");
        }

        sqlx::query(
            "insert into branch_permissions (repo_id, matcher, pattern, kind, position) \
             select r.id, 'pattern', 'p' || n, 'read_only', n \
             from repos r, generate_series(1, 98) n where r.name = 'kibotos'",
        )
        .execute(&app.state.db)
        .await
        .unwrap();
        invalid(&add(&team, body(json!({ "kind": "any" }))).await, "matcher");
    }

    #[sqlx::test]
    async fn preview_lists_the_branches_and_tags_a_matcher_catches(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "release/1", "main");
        app.branch("alice", "kibotos", "release/2", "main");
        let repo = app.git("alice", "kibotos");
        let tip = repo
            .find_reference("refs/heads/main")
            .unwrap()
            .target()
            .unwrap();
        repo.reference("refs/tags/release/v1", tip, false, "x")
            .unwrap();
        let preview = |query: &str| {
            app.get(&format!("{RULES}/preview?{query}"))
                .cookie(&team.alice)
                .send()
        };
        let reply = preview("kind=pattern&value=release/*").await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(
            reply.json,
            json!({ "branches": ["release/1", "release/2"], "tags": ["release/v1"], "more": false })
        );
        assert_eq!(
            preview("kind=any").await.json,
            json!({ "branches": ["feature", "main", "release/1", "release/2"], "tags": [], "more": false })
        );
        assert_eq!(
            preview("kind=branch&value=main").await.json,
            json!({ "branches": ["main"], "tags": [], "more": false })
        );
        for query in [
            "",
            "kind=pattern",
            "kind=glob&value=x",
            "kind=any&value=x",
            "kind=branch&value=a..b",
        ] {
            invalid(&preview(query).await, "matcher");
        }
        for n in 0..101 {
            app.branch("alice", "kibotos", &format!("many/{n:03}"), "main");
        }
        let many = preview("kind=pattern&value=many/*").await.json;
        assert_eq!(
            (many["branches"].as_array().unwrap().len(), &many["more"]),
            (100, &json!(true))
        );
    }

    #[sqlx::test]
    async fn branches_list_the_restriction_kinds_on_each(db: PgPool) {
        let team = team(db, "public").await;
        let app = &team.app;
        added(
            &team,
            json!({ "matcher": { "kind": "branch", "value": "main" }, "kind": "read_only", "exempt": ["bob"] }),
        )
        .await;
        added(
            &team,
            json!({ "matcher": { "kind": "any" }, "kind": "no_deletes" }),
        )
        .await;
        added(
            &team,
            json!({ "matcher": { "kind": "pattern", "value": "main" }, "kind": "no_deletes" }),
        )
        .await;
        let reply = app.get("/repos/alice/kibotos/branches").send().await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let kinds: Vec<(&str, &Value)> = reply.json["branches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|branch| (branch["name"].as_str().unwrap(), &branch["restrictions"]))
            .collect();
        assert_eq!(
            kinds,
            [
                ("main", &json!(["read_only", "no_deletes"])),
                ("feature", &json!(["no_deletes"])),
            ]
        );
        assert!(reply.json["branches"][0]["commit"]["sha"].is_string());
    }

    async fn merge(team: &Team, cookie: &str, head: &Value, delete_source: bool) -> Reply {
        team.app
            .post(&format!("{PULLS}/1/merge"))
            .cookie(cookie)
            .json(json!({ "strategy": "merge", "head": head, "delete_source": delete_source }))
            .send()
            .await
    }

    #[sqlx::test]
    async fn a_read_only_target_blocks_merges_by_anyone_not_exempt(db: PgPool) {
        let team = team(db, "private").await;
        let pull = feature(&team).await;
        added(
            &team,
            json!({ "matcher": { "kind": "branch", "value": "main" }, "kind": "read_only", "exempt": ["bob"] }),
        )
        .await;
        for kind in ["pull_request_only", "fast_forward_only"] {
            added(&team, json!({ "matcher": { "kind": "any" }, "kind": kind })).await;
        }
        let as_alice = show(&team.app, &team.alice, 1).await;
        assert_eq!(
            as_alice["checks"][0],
            json!({ "kind": "read_only", "passed": false, "have": null, "need": null, "reviewers": [], "pipeline": null, "status": null })
        );
        let as_bob = show(&team.app, &team.bob, 1).await;
        assert!(
            as_bob["checks"]
                .as_array()
                .unwrap()
                .iter()
                .all(|check| check["kind"] != "read_only"),
            "{as_bob}"
        );
        let blocked = merge(&team, &team.alice, &pull["head_sha"], false).await;
        refused(&blocked, StatusCode::CONFLICT, "checks_failed");
        assert!(
            blocked.json["error"]["message"]
                .as_str()
                .unwrap()
                .contains("read-only for you"),
            "{blocked:?}"
        );
        let merged = merge(&team, &team.bob, &pull["head_sha"], false).await;
        assert_eq!(merged.status, StatusCode::OK, "{merged:?}");
        assert_eq!(merged.json["state"], "merged");
    }

    #[sqlx::test]
    async fn merging_keeps_a_source_branch_that_cannot_be_deleted(db: PgPool) {
        let team = team(db, "private").await;
        let pull = feature(&team).await;
        added(
            &team,
            json!({ "matcher": { "kind": "pattern", "value": "feat*" }, "kind": "no_deletes", "exempt": ["bob"] }),
        )
        .await;
        added(
            &team,
            json!({ "matcher": { "kind": "any" }, "kind": "pull_request_only" }),
        )
        .await;
        let reply = merge(&team, &team.alice, &pull["head_sha"], true).await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(
            reply.json["note"],
            "feature was kept: branch permission feat* prevents deleting it"
        );
        assert!(
            team.app
                .git("alice", "kibotos")
                .find_reference("refs/heads/feature")
                .is_ok()
        );
    }

    #[sqlx::test]
    async fn an_exempt_merger_deletes_the_source_branch(db: PgPool) {
        let team = team(db, "private").await;
        let pull = feature(&team).await;
        added(
            &team,
            json!({ "matcher": { "kind": "branch", "value": "feature" }, "kind": "read_only", "exempt": ["bob"] }),
        )
        .await;
        let reply = merge(&team, &team.bob, &pull["head_sha"], true).await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["note"], Value::Null);
        assert!(
            team.app
                .git("alice", "kibotos")
                .find_reference("refs/heads/feature")
                .is_err()
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        for (call, body, field) in [
            (
                app.post("/repos/alice/kibotos/branch-permissions"),
                json!({ "matcher": { "kind": "any" }, "kind": "read_only", "exceptions": ["bob"] }),
                "exceptions",
            ),
            (
                app.patch("/repos/alice/kibotos/branch-permissions/1"),
                json!({ "pattern": "release/*" }),
                "pattern",
            ),
            (
                app.put("/repos/alice/kibotos/branch-permissions/order"),
                json!({ "order": [1] }),
                "order",
            ),
        ] {
            unknown(&call.cookie(&team.alice).json(body).send().await, field);
        }
        let extra = add(
            &team,
            json!({ "matcher": { "kind": "branch", "value": "main", "glob": true }, "kind": "read_only" }),
        )
        .await;
        invalid(&extra, "matcher.glob");
    }
}
