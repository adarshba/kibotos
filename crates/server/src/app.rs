use axum::Router;
use axum::extract::State;
use axum::routing::get;
use kibotos_git::Store;
use sqlx::PgPool;

use crate::error::AppError;
use crate::web;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub repos: Store,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .nest("/api/v1", api())
        .fallback(web::serve)
        .with_state(state)
}

fn api() -> Router<AppState> {
    Router::new().fallback(|| async { AppError::NotFound })
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(state): State<AppState>) -> Result<&'static str, AppError> {
    if let Err(err) = kibotos_db::ping(&state.db).await {
        tracing::warn!(%err, "database not ready");
        return Err(AppError::Unavailable("database"));
    }
    if let Err(err) = state.repos.check().await {
        tracing::warn!(%err, "repository storage not ready");
        return Err(AppError::Unavailable("storage"));
    }
    Ok("ok")
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use super::*;

    async fn get(app: Router, uri: &str) -> (StatusCode, String) {
        let res = app
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    async fn app(db: PgPool, dir: &tempfile::TempDir) -> Router {
        let repos = Store::open(dir.path()).await.unwrap();
        router(AppState { db, repos })
    }

    #[sqlx::test]
    async fn healthz_is_ok(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            get(app(db, &dir).await, "/healthz").await,
            (StatusCode::OK, "ok".into())
        );
    }

    #[sqlx::test]
    async fn readyz_is_ok_with_database(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            get(app(db, &dir).await, "/readyz").await,
            (StatusCode::OK, "ok".into())
        );
    }

    #[sqlx::test]
    async fn readyz_fails_when_database_closed(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let app = app(db.clone(), &dir).await;
        db.close().await;
        assert_eq!(
            get(app, "/readyz").await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                r#"{"error":{"code":"unavailable","message":"database unavailable"}}"#.into()
            )
        );
    }

    #[sqlx::test]
    async fn readyz_fails_when_storage_unusable(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let app = app(db, &dir).await;
        let root = dir.path().join("repos");
        let unavailable = (
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":{"code":"unavailable","message":"storage unavailable"}}"#.to_owned(),
        );

        std::fs::set_permissions(&root, Permissions::from_mode(0o500)).unwrap();
        assert_eq!(get(app.clone(), "/readyz").await, unavailable, "read-only");

        std::fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir(&root).unwrap();
        assert_eq!(get(app.clone(), "/readyz").await, unavailable, "missing");

        std::fs::write(&root, "").unwrap();
        assert_eq!(get(app, "/readyz").await, unavailable, "not a directory");
    }

    #[sqlx::test]
    async fn unknown_api_route_is_json_not_found(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            get(app(db, &dir).await, "/api/v1/nope").await,
            (
                StatusCode::NOT_FOUND,
                r#"{"error":{"code":"not_found","message":"not found"}}"#.into()
            )
        );
    }

    #[sqlx::test]
    async fn unknown_page_serves_web_app(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let (status, body) = get(app(db, &dir).await, "/some/repo").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<html"), "{body}");
    }
}
