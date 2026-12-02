use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use ipnet::IpNet;
use kibotos_git::Store;
use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::{OnceCell, Semaphore};
use utoipa::ToSchema;

use crate::auth::{Limiter, Passwords};
use crate::ci::{Hub, Streams};
use crate::error::AppError;
use crate::hook::HookEnv;
use crate::import::Imports;
use crate::outbound::Outbound;
use crate::{api, web};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Signup {
    Open,
    Closed,
}

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub repos: Store,
    pub signup: Signup,
    pub secure_cookies: bool,
    pub passwords: Arc<Passwords>,
    pub limiter: Arc<Limiter>,
    pub hook: Arc<HookEnv>,
    pub ssh_port: u16,
    pub git_slots: Arc<Semaphore>,
    pub git_stall: Duration,
    pub history_slots: Arc<Semaphore>,
    pub trusted_proxies: Arc<[IpNet]>,
    pub hub: Hub,
    pub streams: Streams,
    pub hooks: Outbound,
    pub images: Outbound,
    pub imports: Imports,
    image_key: Arc<OnceCell<Arc<[u8]>>>,
}

impl AppState {
    pub fn new(
        db: PgPool,
        repos: Store,
        signup: Signup,
        secure_cookies: bool,
        hook: HookEnv,
        ssh_port: u16,
    ) -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        Self {
            db,
            repos,
            signup,
            secure_cookies,
            passwords: Arc::new(Passwords::new()),
            limiter: Arc::default(),
            hook: Arc::new(hook),
            ssh_port,
            git_slots: Arc::new(Semaphore::new(2 * cpus)),
            git_stall: Duration::from_secs(30),
            // Apart from git_slots so history never stalls clone and push. Small because
            // concurrent git2 walks contend: on 14 cpus, 4 at once finished a 200k-commit
            // walk every 1.6 s, 14 at once every 7.4 s.
            history_slots: Arc::new(Semaphore::new(cpus.div_ceil(4))),
            trusted_proxies: Arc::from([]),
            hub: Hub::default(),
            streams: Streams::default(),
            hooks: Outbound::new(Vec::new()),
            images: Outbound::new(Vec::new()),
            imports: Imports::default(),
            image_key: Arc::default(),
        }
    }

    pub async fn image_key(&self) -> Result<Arc<[u8]>, AppError> {
        let key = self
            .image_key
            .get_or_try_init(|| async {
                kibotos_db::instance_key(&self.db, "image_proxy")
                    .await
                    .map(Arc::from)
            })
            .await?;
        Ok(key.clone())
    }
}

pub fn router(state: AppState) -> Router {
    let (api, spec) = api::routes();
    let spec = Arc::new(spec);
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route(
            "/api/v1/openapi.json",
            get(move || async move { Json(spec) }),
        )
        .merge(api)
        .fallback(web::serve)
        .with_state(state)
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
        router(AppState::new(
            db,
            repos,
            Signup::Closed,
            false,
            HookEnv::default(),
            2222,
        ))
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
    async fn openapi_spec_is_served(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let (status, body) = get(app(db, &dir).await, "/api/v1/openapi.json").await;
        assert_eq!(status, StatusCode::OK);
        let spec: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(spec, serde_json::to_value(api::openapi()).unwrap());
        assert!(spec["paths"]["/api/v1/auth/login"]["post"].is_object());
    }

    #[sqlx::test]
    async fn unknown_page_serves_web_app(db: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let (status, body) = get(app(db, &dir).await, "/some/repo").await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("<html"), "{body}");
    }
}
