use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::Action;
use kibotos_db::ssh_keys::{self, DeployKey, NewDeployKey};
use serde::Deserialize;
use utoipa::ToSchema;

use super::keys::prepare;
use super::{Json, Path};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeployKeyRequest {
    key: String,
    #[serde(default)]
    title: Option<String>,
    /// Read-only keys clone and fetch; writable ones also push
    #[serde(default = "read_only")]
    #[schema(default = true)]
    read_only: bool,
}

fn read_only() -> bool {
    true
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/keys",
    operation_id = "list_deploy_keys",
    tag = "deploy-keys",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "The repository's deploy keys, newest first", body = Vec<DeployKey>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<Vec<DeployKey>>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage).await?;
    Ok(Json(
        ssh_keys::deploy_list(&state.db, access.repo.id).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/keys",
    operation_id = "create_deploy_key",
    tag = "deploy-keys",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = DeployKeyRequest,
    responses(
        (status = 201, description = "Deploy key added; it reaches this repository over SSH only. The title defaults to the key comment, then its type", body = DeployKey),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 409, description = "key_taken: the key is already a user key or a deploy key", body = ErrorBody),
        (status = 422, description = "invalid_key, weak_key or invalid title", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<DeployKeyRequest>,
) -> Result<(StatusCode, Json<DeployKey>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage).await?;
    let key = prepare(&request.key, request.title)?;
    let created = ssh_keys::deploy_create(
        &state.db,
        NewDeployKey {
            repo_id: access.repo.id,
            title: &key.title,
            public_key: &key.public_key,
            fingerprint: &key.fingerprint,
            read_only: request.read_only,
        },
    )
    .await?;
    tracing::info!(
        repo = access.repo.id,
        key = created.id,
        read_only = created.read_only,
        by = auth.user.id,
        "deploy key added"
    );
    Ok((StatusCode::CREATED, Json(created)))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/keys/{id}",
    operation_id = "delete_deploy_key",
    tag = "deploy-keys",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Deploy key id"),
    ),
    responses(
        (status = 204, description = "Deploy key removed"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, or no such key on it", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<StatusCode, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage).await?;
    if !ssh_keys::deploy_delete(&state.db, access.repo.id, id).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(
        repo = access.repo.id,
        key = id,
        by = auth.user.id,
        "deploy key removed"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;
    use sqlx::PgPool;

    use super::super::keys::tests::{ED25519, ED25519_FINGERPRINT};
    use super::super::testing::{TestApp, unknown};

    #[sqlx::test]
    async fn maintainers_add_list_and_remove_deploy_keys(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "app", "public").await;
        let reply = app
            .post("/repos/alice/app/keys")
            .cookie(&alice)
            .json(json!({ "key": ED25519 }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        assert_eq!(reply.json["title"], "alice@laptop");
        assert_eq!(reply.json["read_only"], true);
        assert_eq!(reply.json["fingerprint"], ED25519_FINGERPRINT);
        let listed = app.get("/repos/alice/app/keys").cookie(&alice).send().await;
        assert_eq!(listed.json, json!([reply.json]));
        assert_eq!(
            app.get("/user/keys").cookie(&alice).send().await.json,
            json!([]),
            "a deploy key is not a user key"
        );

        for call in [
            app.get("/repos/alice/app/keys").cookie(&bob),
            app.post("/repos/alice/app/keys")
                .cookie(&bob)
                .json(json!({ "key": ED25519 })),
            app.delete("/repos/alice/app/keys/1").cookie(&bob),
        ] {
            assert_eq!(call.send().await.status, StatusCode::FORBIDDEN);
        }
        assert_eq!(
            app.get("/repos/alice/app/keys").send().await.status,
            StatusCode::UNAUTHORIZED
        );
        let read = app.token(&alice, &["repo:read"]).await;
        assert_eq!(
            app.get("/repos/alice/app/keys")
                .bearer(&read)
                .send()
                .await
                .status,
            StatusCode::FORBIDDEN
        );

        let id = reply.json["id"].as_i64().unwrap();
        let path = format!("/repos/alice/app/keys/{id}");
        assert_eq!(
            app.delete(&path).cookie(&alice).send().await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.delete(&path).cookie(&alice).send().await.status,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test]
    async fn a_key_is_a_user_key_or_a_deploy_key_and_must_be_valid(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "app", "private").await;
        app.repo(&alice, "web", "private").await;
        let created = app
            .post("/repos/alice/app/keys")
            .cookie(&alice)
            .json(json!({ "key": ED25519, "title": "ci", "read_only": false }))
            .send()
            .await;
        assert_eq!(
            (
                created.status,
                &created.json["read_only"],
                &created.json["title"]
            ),
            (StatusCode::CREATED, &json!(false), &json!("ci"))
        );
        for path in ["/repos/alice/web/keys", "/user/keys"] {
            let reply = app
                .post(path)
                .cookie(&alice)
                .json(json!({ "key": ED25519 }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::CONFLICT, "key_taken"),
                "{path}"
            );
        }
        for (body, field) in [
            (json!({ "key": "nope" }), "key"),
            (json!({ "key": ED25519, "title": " " }), "title"),
        ] {
            let reply = app
                .post("/repos/alice/web/keys")
                .cookie(&alice)
                .json(body)
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field)
            );
        }
        let id = created.json["id"].as_i64().unwrap();
        assert_eq!(
            app.delete(&format!("/repos/alice/web/keys/{id}"))
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND,
            "a key is removed only through its own repository"
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        for (call, body, field) in [(
            app.post("/repos/alice/kibotos/keys"),
            json!({ "key": ED25519, "title": "ci", "readonly": false }),
            "readonly",
        )] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
