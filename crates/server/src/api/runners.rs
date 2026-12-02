use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::validate_repo;
use kibotos_db::runners::{self, Runner};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

use super::{Json, Path};
use crate::app::AppState;
use crate::auth::{self, Admin};
use crate::error::{AppError, ErrorBody};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RunnerRequest {
    /// Lowercase letters, digits, `.`, `_` and `-`, at most 63, starting with a letter or digit
    name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreatedRunner {
    runner: Runner,
    /// `kbr_` and 43 letters and digits; shown only here
    token: String,
}

pub async fn create_runner(
    db: &PgPool,
    name: &str,
    created_by: Option<i64>,
) -> Result<(Runner, String), AppError> {
    if validate_repo(name).is_err() {
        return Err(AppError::invalid(
            "name",
            "name must be 1 to 63 lowercase letters, digits, '.', '_' or '-', starting with a letter or digit",
        ));
    }
    let token = auth::runner_token();
    let runner = runners::create(db, name, &auth::digest(&token), created_by).await?;
    Ok((runner, token))
}

#[utoipa::path(
    get,
    path = "/admin/runners",
    operation_id = "list_runners",
    tag = "admin",
    security(("session" = []), ("token" = [])),
    responses(
        (status = 200, description = "Every runner by name, with how many jobs each is running", body = Vec<Runner>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not a site admin, or a token without the admin scope", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    _admin: Admin,
) -> Result<Json<Vec<Runner>>, AppError> {
    Ok(Json(runners::list(&state.db).await?))
}

#[utoipa::path(
    post,
    path = "/admin/runners",
    operation_id = "create_runner",
    tag = "admin",
    security(("session" = []), ("token" = [])),
    request_body = RunnerRequest,
    responses(
        (status = 201, description = "Runner registered; its token is shown only here", body = CreatedRunner),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not a site admin, or a token without the admin scope; or csrf_required", body = ErrorBody),
        (status = 409, description = "runner_exists", body = ErrorBody),
        (status = 422, description = "invalid name", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Json(request): Json<RunnerRequest>,
) -> Result<(StatusCode, Json<CreatedRunner>), AppError> {
    let (runner, token) = create_runner(&state.db, &request.name, Some(admin.id)).await?;
    tracing::info!(runner = runner.id, by = admin.id, "runner created");
    Ok((StatusCode::CREATED, Json(CreatedRunner { runner, token })))
}

#[utoipa::path(
    delete,
    path = "/admin/runners/{id}",
    operation_id = "delete_runner",
    tag = "admin",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Runner id")),
    responses(
        (status = 204, description = "Runner deleted; its token stops working and the leases of its running jobs expire now, so they are queued again or fail"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not a site admin, or a token without the admin scope; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if !runners::delete(&state.db, id).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(runner = id, by = admin.id, "runner deleted");
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;
    use sqlx::PgPool;

    use super::super::testing::{TestApp, unknown};

    #[sqlx::test]
    async fn admins_create_list_and_delete_runners(db: PgPool) {
        let app = TestApp::new(db).await;
        let root = app.signup("root").await;
        app.make_admin("root").await;
        let reply = app
            .post("/admin/runners")
            .cookie(&root)
            .json(json!({ "name": "builder-1" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        let token = reply.json["token"].as_str().unwrap().to_owned();
        assert!(token.starts_with("kbr_") && token.len() == 47, "{token}");
        assert_eq!(reply.json["runner"]["name"], "builder-1");
        assert_eq!(reply.json["runner"]["created_by"], "root");
        let id = reply.json["runner"]["id"].as_i64().unwrap();

        let reply = app.get("/admin/runners").cookie(&root).send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json.as_array().unwrap().len(), 1);
        assert_eq!(reply.json[0]["running"], 0);
        assert!(reply.json[0].get("token").is_none());

        let claim = app.post("/runner/claim").bearer(&token).send().await;
        assert_eq!(claim.status, StatusCode::NO_CONTENT);
        let reply = app
            .delete(&format!("/admin/runners/{id}"))
            .cookie(&root)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        let reply = app
            .delete(&format!("/admin/runners/{id}"))
            .cookie(&root)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        let claim = app.post("/runner/claim").bearer(&token).send().await;
        assert_eq!(
            (claim.status, claim.code()),
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        );
    }

    #[sqlx::test]
    async fn names_are_checked_and_unique(db: PgPool) {
        let app = TestApp::new(db).await;
        let root = app.signup("root").await;
        app.make_admin("root").await;
        for bad in ["", "Big", "a b", "-x", &"a".repeat(64)] {
            let reply = app
                .post("/admin/runners")
                .cookie(&root)
                .json(json!({ "name": bad }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", "name"),
                "{bad:?}"
            );
        }
        for status in [StatusCode::CREATED, StatusCode::CONFLICT] {
            let reply = app
                .post("/admin/runners")
                .cookie(&root)
                .json(json!({ "name": "one" }))
                .send()
                .await;
            assert_eq!(reply.status, status);
        }
        let reply = app
            .post("/admin/runners")
            .cookie(&root)
            .json(json!({ "name": "one" }))
            .send()
            .await;
        assert_eq!(reply.code(), "runner_exists");
    }

    #[sqlx::test]
    async fn only_site_admins_with_an_admin_scope_manage_runners(db: PgPool) {
        let app = TestApp::new(db).await;
        let root = app.signup("root").await;
        app.make_admin("root").await;
        let alice = app.signup("alice").await;
        let plain = app.token(&root, &["repo:write"]).await;
        let scoped = app.token(&root, &["admin"]).await;
        let reply = app.get("/admin/runners").send().await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        );
        for (who, bearer) in [(Some(&alice), None), (None, Some(&plain))] {
            let mut call = app.get("/admin/runners");
            if let Some(cookie) = who {
                call = call.cookie(cookie);
            }
            if let Some(token) = bearer {
                call = call.bearer(token);
            }
            let reply = call.send().await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::FORBIDDEN, "forbidden")
            );
        }
        let reply = app
            .post("/admin/runners")
            .cookie(&alice)
            .json(json!({ "name": "x" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        let reply = app.delete("/admin/runners/1").cookie(&alice).send().await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        let reply = app.get("/admin/runners").bearer(&scoped).send().await;
        assert_eq!(reply.status, StatusCode::OK);
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.make_admin("alice").await;
        for (call, body, field) in [(
            app.post("/admin/runners"),
            json!({ "name": "build-1", "labels": ["linux"] }),
            "labels",
        )] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
