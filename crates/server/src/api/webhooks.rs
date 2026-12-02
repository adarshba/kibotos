use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::Action;
use kibotos_core::webhook::{HookEvent, Sender};
use kibotos_db::repos::RepoAccess;
use kibotos_db::webhooks::{self, Delivery, DeliverySummary, HookPatch, NewHook, Webhook};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Json, Page, Path, Query};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};

const MIN_SECRET: usize = 16;
const MAX_SECRET: usize = 256;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookRequest {
    url: String,
    /// The events to send; ping is sent only by the test endpoint
    #[schema(value_type = Vec<HookEvent>)]
    events: Vec<String>,
    /// 16 to 256 characters; generated when omitted
    #[serde(default)]
    secret: Option<String>,
    #[serde(default)]
    #[schema(default = true)]
    active: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookUpdateRequest {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    #[schema(value_type = Option<Vec<HookEvent>>)]
    events: Option<Vec<String>>,
    #[serde(default)]
    secret: Option<String>,
    /// true reactivates a disabled hook and clears its failure count
    #[serde(default)]
    active: Option<bool>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreatedWebhook {
    webhook: Webhook,
    /// Shown once; sign-check deliveries with it
    secret: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DeliveryPage {
    deliveries: Vec<DeliverySummary>,
    more: bool,
}

async fn manage(
    state: &AppState,
    auth: &Auth,
    owner: &str,
    name: &str,
) -> Result<RepoAccess, AppError> {
    auth::repo(state, Some(auth), owner, name, Action::Manage).await
}

async fn hook(state: &AppState, access: &RepoAccess, id: i64) -> Result<Webhook, AppError> {
    webhooks::find(&state.db, access.repo.id, id)
        .await?
        .ok_or(AppError::NotFound)
}

fn check_url(state: &AppState, url: &str) -> Result<(), AppError> {
    state
        .hooks
        .check(url)
        .map(drop)
        .map_err(|refused| AppError::invalid("url", refused.to_string()))
}

fn check_events(events: &[String]) -> Result<Vec<HookEvent>, AppError> {
    let mut parsed = Vec::with_capacity(events.len());
    for event in events {
        let event: HookEvent = event
            .parse()
            .ok()
            .filter(|event| *event != HookEvent::Ping)
            .ok_or_else(|| {
                AppError::invalid(
                    "events",
                    format!("unknown event '{event}'; use push, pull_request, issue, comment or pipeline"),
                )
            })?;
        if !parsed.contains(&event) {
            parsed.push(event);
        }
    }
    if parsed.is_empty() {
        return Err(AppError::invalid("events", "choose at least one event"));
    }
    Ok(parsed)
}

fn check_secret(secret: &str) -> Result<(), AppError> {
    let len = secret.chars().count();
    if !(MIN_SECRET..=MAX_SECRET).contains(&len) || secret.contains('\0') {
        return Err(AppError::invalid(
            "secret",
            format!("secret must be {MIN_SECRET} to {MAX_SECRET} characters"),
        ));
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/hooks",
    operation_id = "list_webhooks",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "The repository's webhooks with their latest delivery; secrets are never returned", body = Vec<Webhook>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<Vec<Webhook>>, AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    Ok(Json(webhooks::list(&state.db, access.repo.id).await?))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/hooks",
    operation_id = "create_webhook",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = WebhookRequest,
    responses(
        (status = 201, description = "Webhook created; the secret is in this response only", body = CreatedWebhook),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid url (scheme, user name, length, a private or loopback address), events or secret", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<WebhookRequest>,
) -> Result<(StatusCode, Json<CreatedWebhook>), AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    check_url(&state, &request.url)?;
    let events = check_events(&request.events)?;
    let secret = match request.secret {
        Some(secret) => {
            check_secret(&secret)?;
            secret
        }
        None => auth::secret(),
    };
    let webhook = webhooks::create(
        &state.db,
        NewHook {
            repo_id: access.repo.id,
            url: &request.url,
            events: &events,
            secret: &secret,
            active: request.active.unwrap_or(true),
        },
    )
    .await?;
    tracing::info!(
        repo = access.repo.id,
        hook = webhook.id,
        by = auth.user.id,
        "webhook created"
    );
    Ok((
        StatusCode::CREATED,
        Json(CreatedWebhook { webhook, secret }),
    ))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/hooks/{id}",
    operation_id = "update_webhook",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Webhook id"),
    ),
    request_body = WebhookUpdateRequest,
    responses(
        (status = 200, description = "Updated webhook; deactivating it fails its pending deliveries", body = Webhook),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the webhook", body = ErrorBody),
        (status = 422, description = "invalid url, events or secret", body = ErrorBody),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
    Json(request): Json<WebhookUpdateRequest>,
) -> Result<Json<Webhook>, AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    if let Some(url) = &request.url {
        check_url(&state, url)?;
    }
    let events = request.events.as_deref().map(check_events).transpose()?;
    if let Some(secret) = &request.secret {
        check_secret(secret)?;
    }
    let webhook = webhooks::update(
        &state.db,
        access.repo.id,
        id,
        HookPatch {
            url: request.url.as_deref(),
            events: events.as_deref(),
            secret: request.secret.as_deref(),
            active: request.active,
        },
    )
    .await?
    .ok_or(AppError::NotFound)?;
    tracing::info!(
        repo = access.repo.id,
        hook = id,
        by = auth.user.id,
        "webhook updated"
    );
    Ok(Json(webhook))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/hooks/{id}",
    operation_id = "delete_webhook",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Webhook id"),
    ),
    responses(
        (status = 204, description = "Webhook and its delivery log deleted"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the webhook", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<StatusCode, AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    if !webhooks::delete(&state.db, access.repo.id, id).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(
        repo = access.repo.id,
        hook = id,
        by = auth.user.id,
        "webhook deleted"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/hooks/{id}/test",
    operation_id = "test_webhook",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Webhook id"),
    ),
    responses(
        (status = 202, description = "A ping delivery is queued", body = DeliverySummary),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the webhook", body = ErrorBody),
        (status = 409, description = "webhook_disabled", body = ErrorBody),
    )
)]
pub async fn test(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<(StatusCode, Json<DeliverySummary>), AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    let sender = Sender::User {
        username: auth.user.username.clone(),
    };
    let summary = webhooks::ping(&state.db, access.repo.id, id, Some(sender))
        .await?
        .ok_or(AppError::NotFound)?;
    Ok((StatusCode::ACCEPTED, Json(summary)))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/hooks/{id}/deliveries",
    operation_id = "list_deliveries",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Webhook id"),
        Page,
    ),
    responses(
        (status = 200, description = "Deliveries of the last 30 days, newest first, 30 per page", body = DeliveryPage),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the webhook", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn deliveries(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
    Query(page): Query<Page>,
) -> Result<Json<DeliveryPage>, AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    let page = page.number()?;
    let webhook = hook(&state, &access, id).await?;
    let (deliveries, more) = webhooks::deliveries(&state.db, webhook.id, page).await?;
    Ok(Json(DeliveryPage { deliveries, more }))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/hooks/{id}/deliveries/{delivery}",
    operation_id = "show_delivery",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Webhook id"),
        ("delivery" = i64, Path, description = "Delivery id"),
    ),
    responses(
        (status = 200, description = "The delivery with the request sent and the response received, its body cut at 16 KiB", body = Delivery),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the webhook or the delivery", body = ErrorBody),
    )
)]
pub async fn delivery(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id, delivery)): Path<(String, String, i64, i64)>,
) -> Result<Json<Delivery>, AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    let webhook = hook(&state, &access, id).await?;
    let found = webhooks::delivery(&state.db, webhook.id, delivery)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(found))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/hooks/{id}/deliveries/{delivery}/redeliver",
    operation_id = "redeliver",
    tag = "webhooks",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Webhook id"),
        ("delivery" = i64, Path, description = "Delivery id"),
    ),
    responses(
        (status = 201, description = "A new delivery of the same payload, under a new delivery id", body = DeliverySummary),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the webhook or the delivery", body = ErrorBody),
        (status = 409, description = "webhook_disabled", body = ErrorBody),
    )
)]
pub async fn redeliver(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id, delivery)): Path<(String, String, i64, i64)>,
) -> Result<(StatusCode, Json<DeliverySummary>), AppError> {
    let access = manage(&state, &auth, &owner, &name).await?;
    let webhook = hook(&state, &access, id).await?;
    let summary = webhooks::redeliver(&state.db, webhook.id, delivery)
        .await?
        .ok_or(AppError::NotFound)?;
    tracing::info!(
        repo = access.repo.id,
        hook = id,
        delivery,
        again = summary.id,
        by = auth.user.id,
        "webhook delivery queued again"
    );
    Ok((StatusCode::CREATED, Json(summary)))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use tokio_util::sync::CancellationToken;

    use super::super::testing::{TestApp, unknown};
    use crate::outbound::Outbound;
    use crate::webhook::{SIGNATURE_HEADER, sign, worker};

    fn hook_body(url: &str) -> Value {
        json!({ "url": url, "events": ["issue", "push"], "secret": "0123456789abcdef" })
    }

    #[sqlx::test]
    async fn maintainers_manage_hooks_and_the_secret_is_shown_once(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "app", "public").await;
        let created = app
            .post("/repos/alice/app/hooks")
            .cookie(&alice)
            .json(json!({ "url": "https://hooks.example.com/in", "events": ["push", "push"] }))
            .send()
            .await;
        assert_eq!(created.status, StatusCode::CREATED, "{created:?}");
        let secret = created.json["secret"].as_str().unwrap();
        assert_eq!(secret.len(), 43, "a generated secret");
        let webhook = &created.json["webhook"];
        assert_eq!(webhook["events"], json!(["push"]));
        assert_eq!(
            (&webhook["active"], &webhook["failures"]),
            (&json!(true), &json!(0))
        );
        assert_eq!(webhook["last_delivery"], Value::Null);
        assert!(webhook.get("secret").is_none());
        let id = webhook["id"].as_i64().unwrap();

        let listed = app
            .get("/repos/alice/app/hooks")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(listed.json, json!([webhook]));
        assert!(!listed.json.to_string().contains(secret));

        let path = format!("/repos/alice/app/hooks/{id}");
        let patched = app
            .patch(&path)
            .cookie(&alice)
            .json(json!({ "events": ["issue"], "active": false }))
            .send()
            .await;
        assert_eq!(patched.status, StatusCode::OK);
        assert_eq!(
            (&patched.json["events"], &patched.json["active"]),
            (&json!(["issue"]), &json!(false))
        );
        let refused = app
            .post(&format!("{path}/test"))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(
            (refused.status, refused.code()),
            (StatusCode::CONFLICT, "webhook_disabled")
        );
        app.patch(&path)
            .cookie(&alice)
            .json(json!({ "active": true }))
            .send()
            .await;
        let pinged = app
            .post(&format!("{path}/test"))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(pinged.status, StatusCode::ACCEPTED);
        assert_eq!(pinged.json["event"], "ping");
        let detail = app
            .get(&format!("{path}/deliveries/{}", pinged.json["id"]))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(detail.json["request"]["body"]["hook_id"], id);
        assert_eq!(
            detail.json["request"]["body"]["sender"],
            json!({ "username": "alice" })
        );
        assert_eq!(detail.json["response"], Value::Null);

        for call in [
            app.get("/repos/alice/app/hooks").cookie(&bob),
            app.post("/repos/alice/app/hooks")
                .cookie(&bob)
                .json(hook_body("https://x.example/")),
            app.patch(&path).cookie(&bob).json(json!({})),
            app.delete(&path).cookie(&bob),
            app.post(&format!("{path}/test")).cookie(&bob),
            app.get(&format!("{path}/deliveries")).cookie(&bob),
        ] {
            assert_eq!(call.send().await.status, StatusCode::FORBIDDEN);
        }
        assert_eq!(
            app.get("/repos/alice/app/hooks").send().await.status,
            StatusCode::UNAUTHORIZED
        );
        for missing in [
            app.patch("/repos/alice/app/hooks/999")
                .cookie(&alice)
                .json(json!({})),
            app.delete("/repos/alice/app/hooks/999").cookie(&alice),
            app.post("/repos/alice/app/hooks/999/test").cookie(&alice),
            app.get("/repos/alice/app/hooks/999/deliveries")
                .cookie(&alice),
            app.get(&format!("{path}/deliveries/999")).cookie(&alice),
            app.post(&format!("{path}/deliveries/999/redeliver"))
                .cookie(&alice),
            app.get("/repos/alice/nope/hooks").cookie(&alice),
        ] {
            assert_eq!(missing.send().await.status, StatusCode::NOT_FOUND);
        }
        assert_eq!(
            app.delete(&path).cookie(&alice).send().await.status,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            app.get("/repos/alice/app/hooks")
                .cookie(&alice)
                .send()
                .await
                .json,
            json!([])
        );
    }

    #[sqlx::test]
    async fn urls_events_and_secrets_are_checked(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "app", "private").await;
        let cases = [
            (
                json!({ "url": "ftp://example.com/", "events": ["push"] }),
                "url",
                "http",
            ),
            (
                json!({ "url": "https://u:p@example.com/", "events": ["push"] }),
                "url",
                "user name",
            ),
            (
                json!({ "url": "http://127.0.0.2:38151/", "events": ["push"] }),
                "url",
                "loopback",
            ),
            (
                json!({ "url": "http://10.0.0.1/", "events": ["push"] }),
                "url",
                "private",
            ),
            (
                json!({ "url": format!("https://example.com/{}", "a".repeat(2048)), "events": ["push"] }),
                "url",
                "2048",
            ),
            (
                json!({ "url": "https://example.com/", "events": [] }),
                "events",
                "at least one",
            ),
            (
                json!({ "url": "https://example.com/", "events": ["ping"] }),
                "events",
                "unknown",
            ),
            (
                json!({ "url": "https://example.com/", "events": ["deploy"] }),
                "events",
                "unknown",
            ),
            (
                json!({ "url": "https://example.com/", "events": ["push"], "secret": "short" }),
                "secret",
                "16",
            ),
            (
                json!({ "url": "https://example.com/", "events": ["push"], "secret": "x".repeat(257) }),
                "secret",
                "256",
            ),
        ];
        for (body, field, says) in cases {
            let reply = app
                .post("/repos/alice/app/hooks")
                .cookie(&alice)
                .json(body.clone())
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field),
                "{body}"
            );
            let message = reply.json["error"]["message"].as_str().unwrap();
            assert!(message.contains(says), "{message}");
        }
        let created = app
            .post("/repos/alice/app/hooks")
            .cookie(&alice)
            .json(hook_body("https://example.com/"))
            .send()
            .await;
        let id = created.json["webhook"]["id"].as_i64().unwrap();
        for (body, field) in [
            (json!({ "url": "http://169.254.169.254/" }), "url"),
            (json!({ "events": [] }), "events"),
            (json!({ "secret": "short" }), "secret"),
        ] {
            let reply = app
                .patch(&format!("/repos/alice/app/hooks/{id}"))
                .cookie(&alice)
                .json(body)
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field)
            );
        }
    }

    type Seen = Arc<Mutex<Vec<(HeaderMap, Bytes)>>>;

    async fn receiver(reply: &'static str) -> (SocketAddr, Seen) {
        let seen: Seen = Arc::default();
        let router = Router::new().route(
            "/hook",
            post({
                let seen = seen.clone();
                move |headers: HeaderMap, body: Bytes| async move {
                    seen.lock().unwrap().push((headers, body));
                    reply
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (addr, seen)
    }

    async fn settled(app: &TestApp, path: &str, cookie: &str) -> Value {
        for _ in 0..100 {
            let page = app.get(path).cookie(cookie).send().await;
            let done = page.json["deliveries"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row["status"] != "pending" && row["status"] != "delivering");
            if done && !page.json["deliveries"].as_array().unwrap().is_empty() {
                return page.json;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("deliveries did not settle");
    }

    #[sqlx::test]
    async fn a_response_body_with_a_nul_byte_is_recorded_as_a_success(db: PgPool) {
        let app = TestApp::new(db)
            .await
            .with(|state| state.hooks = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]));
        let alice = app.signup("alice").await;
        app.repo(&alice, "app", "private").await;
        let (addr, _) = receiver("ok\0").await;
        let created = app
            .post("/repos/alice/app/hooks")
            .cookie(&alice)
            .json(hook_body(&format!("http://{addr}/hook")))
            .send()
            .await;
        assert_eq!(created.status, StatusCode::CREATED, "{created:?}");
        let id = created.json["webhook"]["id"].as_i64().unwrap();
        let ping = app
            .post(&format!("/repos/alice/app/hooks/{id}/test"))
            .cookie(&alice)
            .send()
            .await;
        assert!(ping.status.is_success(), "{ping:?}");
        let stop = CancellationToken::new();
        tokio::spawn(worker(
            app.state.db.clone(),
            app.state.hooks.clone(),
            stop.clone(),
        ));
        let deliveries = format!("/repos/alice/app/hooks/{id}/deliveries");
        let page = settled(&app, &deliveries, &alice).await;
        stop.cancel();
        let row = &page["deliveries"][0];
        assert_eq!(
            (&row["status"], &row["attempts"]),
            (&json!("succeeded"), &json!(1)),
            "{row}"
        );
        let detail = app
            .get(&format!("{deliveries}/{}", row["id"]))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(detail.json["response"]["body"], "ok\u{fffd}");
    }

    #[sqlx::test]
    async fn the_worker_signs_issue_events_and_redelivers_the_same_body(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "app", "private").await;
        let (addr, seen) = receiver("ok").await;
        let created = app
            .post("/repos/alice/app/hooks")
            .cookie(&alice)
            .json(hook_body(&format!("http://{addr}/hook")))
            .send()
            .await;
        assert_eq!(
            (created.status, created.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "url"),
            "loopback needs the allow-list"
        );
        let app =
            app.with(|state| state.hooks = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]));
        let created = app
            .post("/repos/alice/app/hooks")
            .cookie(&alice)
            .json(hook_body(&format!("http://{addr}/hook")))
            .send()
            .await;
        assert_eq!(created.status, StatusCode::CREATED, "{created:?}");
        let id = created.json["webhook"]["id"].as_i64().unwrap();
        let issue = app
            .post("/repos/alice/app/issues")
            .cookie(&alice)
            .json(json!({ "title": "Webhooks", "body": "go" }))
            .send()
            .await;
        assert_eq!(issue.status, StatusCode::CREATED);
        let stop = CancellationToken::new();
        tokio::spawn(worker(
            app.state.db.clone(),
            app.state.hooks.clone(),
            stop.clone(),
        ));
        let deliveries = format!("/repos/alice/app/hooks/{id}/deliveries");
        let page = settled(&app, &deliveries, &alice).await;
        let row = &page["deliveries"][0];
        assert_eq!(
            (&row["status"], &row["response_status"], &row["action"]),
            (&json!("succeeded"), &json!(200), &json!("opened"))
        );
        let (headers, body) = seen.lock().unwrap()[0].clone();
        assert_eq!(
            headers[SIGNATURE_HEADER],
            sign("0123456789abcdef", &body).as_str()
        );
        assert_eq!(headers["x-kibotos-event"], "issue");
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sent["issue"]["title"], "Webhooks");
        assert_eq!(sent["repository"]["full_name"], "alice/app");

        let again = app
            .post(&format!("{deliveries}/{}/redeliver", row["id"]))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(again.status, StatusCode::CREATED);
        assert_eq!(again.json["redelivery_of"], row["id"]);
        for _ in 0..100 {
            let count = seen.lock().unwrap().len();
            if count == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop.cancel();
        let (again_headers, again_body) = seen.lock().unwrap()[1].clone();
        assert_eq!(again_body, body, "the same payload");
        assert_ne!(
            again_headers["x-kibotos-delivery"],
            headers["x-kibotos-delivery"]
        );
        let detail = app
            .get(&format!("{deliveries}/{}", row["id"]))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(detail.json["response"]["body"], "ok");
        assert_eq!(
            detail.json["request"]["headers"]["x-kibotos-event"],
            "issue"
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        for (call, body, field) in [
            (
                app.post("/repos/alice/kibotos/hooks"),
                json!({ "url": "https://example.com/hook", "events": ["push"], "content_type": "json" }),
                "content_type",
            ),
            (
                app.patch("/repos/alice/kibotos/hooks/1"),
                json!({ "enabled": true }),
                "enabled",
            ),
        ] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
