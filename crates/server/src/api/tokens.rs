use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::Scope;
use kibotos_db::tokens::{self, NewToken, Token};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use super::{Json, Path, check_required};
use crate::app::AppState;
use crate::auth::{self, Session, TOKEN_PREFIX};
use crate::error::{AppError, ErrorBody};

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TokenRequest {
    name: String,
    scopes: Vec<Scope>,
    #[serde(default, with = "time::serde::rfc3339::option")]
    expires_at: Option<OffsetDateTime>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreatedToken {
    token: Token,
    secret: String,
}

#[utoipa::path(
    get,
    path = "/user/tokens",
    operation_id = "list_tokens",
    tag = "user",
    security(("session" = [])),
    responses(
        (status = 200, description = "Your tokens, newest first", body = Vec<Token>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Vec<Token>>, AppError> {
    Ok(Json(tokens::list(&state.db, session.user.id).await?))
}

#[utoipa::path(
    post,
    path = "/user/tokens",
    operation_id = "create_token",
    tag = "user",
    security(("session" = [])),
    request_body = TokenRequest,
    responses(
        (status = 201, description = "Token created; the secret is shown only here", body = CreatedToken),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden (admin scope for a non-admin), or csrf_required", body = ErrorBody),
        (status = 409, description = "token_name_taken", body = ErrorBody),
        (status = 422, description = "invalid name, scopes or expires_at", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    session: Session,
    Json(request): Json<TokenRequest>,
) -> Result<(StatusCode, Json<CreatedToken>), AppError> {
    check_required("name", &request.name, 100)?;
    let mut scopes = request.scopes;
    scopes.sort_by_key(|scope| scope.as_str());
    scopes.dedup();
    if scopes.is_empty() {
        return Err(AppError::invalid("scopes", "pick at least one scope"));
    }
    if request
        .expires_at
        .is_some_and(|at| at <= OffsetDateTime::now_utc())
    {
        return Err(AppError::invalid(
            "expires_at",
            "expires_at must be in the future",
        ));
    }
    if scopes.contains(&Scope::Admin) && !session.user.is_admin {
        return Err(AppError::Forbidden);
    }
    let secret = format!("{TOKEN_PREFIX}{}", auth::secret());
    let token = tokens::create(
        &state.db,
        NewToken {
            user_id: session.user.id,
            name: &request.name,
            token_hash: &auth::digest(&secret),
            scopes: &scopes,
            expires_at: request.expires_at,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(CreatedToken { token, secret })))
}

#[utoipa::path(
    delete,
    path = "/user/tokens/{id}",
    operation_id = "delete_token",
    tag = "user",
    security(("session" = [])),
    params(("id" = i64, Path, description = "Token id")),
    responses(
        (status = 204, description = "Token revoked"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "csrf_required", body = ErrorBody),
        (status = 404, description = "not_found, also for another user's token", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if tokens::delete(&state.db, session.user.id, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;
    use sqlx::PgPool;

    use super::super::testing::{TestApp, unknown};

    #[sqlx::test]
    async fn create_shows_the_secret_once_and_lists_without_it(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app
            .post("/user/tokens")
            .cookie(&cookie)
            .json(json!({
                "name": "ci",
                "scopes": ["repo:write", "repo:read", "repo:read"],
                "expires_at": "2999-01-01T00:00:00Z",
            }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);
        let secret = reply.json["secret"].as_str().unwrap();
        assert!(secret.starts_with("kbt_"));
        assert_eq!(secret.len(), 47);
        assert!(secret[4..].chars().all(|c| c.is_ascii_alphanumeric()));
        let token = &reply.json["token"];
        assert_eq!(token["name"], "ci");
        assert_eq!(token["scopes"], json!(["repo:read", "repo:write"]));
        assert_eq!(token["expires_at"], "2999-01-01T00:00:00Z");
        assert_eq!(token["last_used_at"], json!(null));

        let listed = app.get("/user/tokens").cookie(&cookie).send().await;
        assert_eq!(listed.status, StatusCode::OK);
        assert_eq!(listed.json, json!([token]));
        assert!(!listed.json.to_string().contains(secret));

        let used = app.get("/user").bearer(secret).send().await;
        assert_eq!(used.status, StatusCode::OK);
        let listed = app.get("/user/tokens").cookie(&cookie).send().await;
        assert!(listed.json[0]["last_used_at"].is_string());
    }

    #[sqlx::test]
    async fn create_refusals(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        app.token(&cookie, &["repo:read"]).await;
        let cases = [
            (json!({ "name": "", "scopes": ["repo:read"] }), "name"),
            (json!({ "name": "  ", "scopes": ["repo:read"] }), "name"),
            (json!({ "name": "a\0b", "scopes": ["repo:read"] }), "name"),
            (
                json!({ "name": "x".repeat(101), "scopes": ["repo:read"] }),
                "name",
            ),
            (json!({ "name": "ci", "scopes": [] }), "scopes"),
            (
                json!({ "name": "ci", "scopes": ["repo:read"], "expires_at": "2001-01-01T00:00:00Z" }),
                "expires_at",
            ),
        ];
        for (body, field) in cases {
            let reply = app
                .post("/user/tokens")
                .cookie(&cookie)
                .json(body.clone())
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field),
                "{body}"
            );
        }
        let reply = app
            .post("/user/tokens")
            .cookie(&cookie)
            .json(json!({ "name": "ci", "scopes": ["repo:delete"] }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "scopes[0]"),
            "unknown scope"
        );

        app.post("/user/tokens")
            .cookie(&cookie)
            .json(json!({ "name": "ci", "scopes": ["repo:read"] }))
            .send()
            .await;
        let reply = app
            .post("/user/tokens")
            .cookie(&cookie)
            .json(json!({ "name": "ci", "scopes": ["repo:read"] }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::CONFLICT, "token_name_taken")
        );
    }

    #[sqlx::test]
    async fn only_admins_grant_admin(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let root = app.signup("root").await;
        app.make_admin("root").await;
        let body = json!({ "name": "ops", "scopes": ["admin"] });

        let reply = app
            .post("/user/tokens")
            .cookie(&alice)
            .json(body.clone())
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::FORBIDDEN, "forbidden")
        );
        let reply = app
            .post("/user/tokens")
            .cookie(&root)
            .json(body)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);
    }

    #[sqlx::test]
    async fn tokens_cannot_manage_tokens(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let token = app.token(&cookie, &["repo:write"]).await;
        for call in [
            app.get("/user/tokens"),
            app.post("/user/tokens")
                .json(json!({ "name": "x", "scopes": ["repo:read"] })),
            app.delete("/user/tokens/1"),
        ] {
            assert_eq!(
                call.bearer(&token).send().await.status,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            app.get("/user/tokens").send().await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test]
    async fn revoke_stops_the_token(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let secret = app.token(&alice, &["repo:read"]).await;
        let id = app.get("/user/tokens").cookie(&alice).send().await.json[0]["id"]
            .as_i64()
            .unwrap();

        let reply = app
            .delete(&format!("/user/tokens/{id}"))
            .cookie(&bob)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "another user's token");
        assert_eq!(
            app.get("/user/repos").bearer(&secret).send().await.status,
            StatusCode::OK
        );

        let reply = app
            .delete(&format!("/user/tokens/{id}"))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(
            app.get("/user/repos").bearer(&secret).send().await.status,
            StatusCode::UNAUTHORIZED
        );
        let reply = app
            .delete(&format!("/user/tokens/{id}"))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    async fn expired_tokens_are_rejected(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let secret = app.token(&cookie, &["repo:read"]).await;
        sqlx::query("update access_tokens set expires_at = now() - interval '1 second'")
            .execute(&app.state.db)
            .await
            .unwrap();
        let reply = app.get("/user").bearer(&secret).send().await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        for (call, body, field) in [(
            app.post("/user/tokens"),
            json!({ "name": "ci", "scopes": ["repo:read"], "expires": "2030-01-01T00:00:00Z" }),
            "expires",
        )] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
