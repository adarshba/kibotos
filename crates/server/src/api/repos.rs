use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Action, Role, Visibility, validate_repo};
use kibotos_db::repos::{self, NewRepo, Repo, RepoPatch};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Json, Page, Path, Query, check_len};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};

const MAX_DESCRIPTION: usize = 500;

#[derive(Debug, Serialize, ToSchema)]
pub struct RepoDetail {
    #[serde(flatten)]
    repo: Repo,
    empty: bool,
    branches: usize,
    tags: usize,
    #[schema(required = true)]
    role: Option<Role>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RepoRequest {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<Visibility>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RepoUpdateRequest {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<Visibility>,
}

async fn detail(state: &AppState, repo: Repo, role: Option<Role>) -> Result<RepoDetail, AppError> {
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
        role,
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
    params(Page),
    responses(
        (status = 200, description = "Public repositories plus private ones you have a role on, 50 per page", body = Vec<Repo>),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Repo>>, AppError> {
    if let Some(auth) = &auth {
        auth.require(Action::Read)?;
    }
    let page = page.number()?;
    let viewer = auth.map(|auth| auth.user.id);
    Ok(Json(repos::list_visible(&state.db, viewer, page).await?))
}

#[utoipa::path(
    post,
    path = "/repos",
    operation_id = "create_repo",
    tag = "repos",
    security(("session" = []), ("token" = [])),
    request_body = RepoRequest,
    responses(
        (status = 201, description = "Repository created under your account, private unless asked", body = RepoDetail),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 409, description = "repo_exists", body = ErrorBody),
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

    let mut tx = state.db.begin().await?;
    let repo = repos::insert(
        &mut tx,
        NewRepo {
            owner_id: auth.user.id,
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
    tracing::info!(repo = repo.id, owner = %repo.owner, name = %repo.name, "repository created");
    let detail = detail(&state, repo, Some(Role::Owner)).await?;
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
        (status = 200, description = "The repository, whether it has any refs, its branch and tag counts, and your role", body = RepoDetail),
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
    Ok(Json(detail(&state, access.repo, access.role).await?))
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
        (status = 422, description = "invalid description", body = ErrorBody),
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
    let repo = repos::update(
        &state.db,
        access.repo.id,
        RepoPatch {
            description: request.description.as_deref(),
            visibility: request.visibility,
        },
    )
    .await?
    .ok_or(AppError::NotFound)?;
    Ok(Json(detail(&state, repo, access.role).await?))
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

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::TestApp;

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
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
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
            (StatusCode::INTERNAL_SERVER_ERROR, "internal")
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
}
