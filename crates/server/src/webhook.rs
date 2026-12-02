use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use hmac::{Hmac, KeyInit, Mac};
use kibotos_core::webhook::{HookEvent, Payload, Sender, Subject};
use kibotos_db::webhooks::{self, Claimed, Outcome, Received};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Map, Value};
use sha2::Sha256;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::auth::hex;
use crate::hook::RefUpdate;
use crate::outbound::{Outbound, describe};

const TICK: Duration = Duration::from_secs(1);
const PRUNE_EVERY: Duration = Duration::from_hours(1);
const BATCH: i64 = 8;
const MAX_RESPONSE: usize = 16 * 1024;
pub const EVENT_HEADER: &str = "x-kibotos-event";
pub const DELIVERY_HEADER: &str = "x-kibotos-delivery";
pub const SIGNATURE_HEADER: &str = "x-kibotos-signature-256";

pub fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    mac.update(body);
    format!("sha256={}", hex(&mac.finalize().into_bytes()))
}

fn header_map(headers: &HeaderMap) -> Value {
    let mut map = Map::new();
    for (name, value) in headers {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        map.entry(name.as_str())
            .and_modify(|joined| {
                if let Value::String(joined) = joined {
                    joined.push_str(", ");
                    joined.push_str(&value);
                }
            })
            .or_insert(Value::String(value.clone()));
    }
    Value::Object(map)
}

pub async fn deliver(outbound: &Outbound, claimed: &Claimed) -> Outcome {
    let body = serde_json::to_vec(&claimed.payload).unwrap_or_default();
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_static("kibotos-hookshot"),
    );
    for (name, value) in [
        (EVENT_HEADER, claimed.event.as_str().to_owned()),
        (DELIVERY_HEADER, claimed.guid.clone()),
        (SIGNATURE_HEADER, sign(&claimed.secret, &body)),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    let mut outcome = Outcome {
        headers: header_map(&headers),
        ..Outcome::default()
    };
    let url = match outbound.check(&claimed.url) {
        Ok(url) => url,
        Err(refused) => {
            outcome.error = Some(format!("refused: {refused}"));
            return outcome;
        }
    };
    let started = Instant::now();
    let sent = outbound
        .client()
        .post(url)
        .headers(headers)
        .body(body)
        .send()
        .await;
    match sent {
        Ok(mut response) => {
            let status = i32::from(response.status().as_u16());
            let headers = header_map(response.headers());
            let mut bytes = Vec::new();
            let mut truncated = false;
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        let room = MAX_RESPONSE - bytes.len();
                        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
                        if chunk.len() > room {
                            truncated = true;
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        outcome.error = Some(format!("reading the response: {}", describe(&err)));
                        break;
                    }
                }
            }
            outcome.response = Some(Received {
                status,
                headers,
                body: String::from_utf8_lossy(&bytes).replace('\0', "\u{FFFD}"),
                truncated,
            });
        }
        Err(err) => outcome.error = Some(describe(&err)),
    }
    outcome.duration_ms = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
    outcome
}

pub async fn worker(db: PgPool, outbound: Outbound, stop: CancellationToken) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut pruned: Option<Instant> = None;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            _ = tick.tick() => {}
        }
        if let Err(err) = webhooks::expire(&db).await {
            tracing::warn!(%err, "expiring webhook leases failed");
        }
        if pruned.is_none_or(|at| at.elapsed() >= PRUNE_EVERY) {
            match webhooks::prune(&db).await {
                Ok(count) if count > 0 => tracing::info!(count, "old webhook deliveries pruned"),
                Ok(_) => {}
                Err(err) => tracing::warn!(%err, "pruning webhook deliveries failed"),
            }
            pruned = Some(Instant::now());
        }
        let batch = match webhooks::claim(&db, BATCH).await {
            Ok(batch) => batch,
            Err(err) => {
                tracing::warn!(%err, "claiming webhook deliveries failed");
                continue;
            }
        };
        join_all(batch.iter().map(|claimed| async {
            let outcome = deliver(&outbound, claimed).await;
            tracing::info!(
                hook = claimed.webhook_id,
                delivery = claimed.id,
                attempt = claimed.attempts,
                status = outcome.response.as_ref().map(|response| response.status),
                error = outcome.error.as_deref(),
                "webhook delivered"
            );
            if let Err(err) = webhooks::record(&db, claimed, &outcome).await {
                tracing::error!(delivery = claimed.id, %err, "recording a webhook delivery failed");
            }
        }))
        .await;
    }
}

pub async fn sender(
    db: &PgPool,
    user: Option<i64>,
    deploy_key: Option<i64>,
) -> Result<Option<Sender>, kibotos_db::Error> {
    if let Some(id) = deploy_key {
        let title = kibotos_db::ssh_keys::deploy_title(db, id).await?;
        return Ok(title.map(|deploy_key| Sender::DeployKey { deploy_key }));
    }
    match user {
        Some(id) => webhooks::user(&mut *db.acquire().await?, id).await,
        None => Ok(None),
    }
}

pub async fn push(
    db: &PgPool,
    git_dir: &Path,
    repo_id: i64,
    sender: Option<Sender>,
    updates: &[RefUpdate],
) -> Result<(), kibotos_db::Error> {
    let mut conn = db.acquire().await?;
    if !webhooks::subscribed(&mut conn, repo_id, HookEvent::Push).await? {
        return Ok(());
    }
    let Some(repository) = webhooks::repository(&mut conn, repo_id).await? else {
        return Ok(());
    };
    for update in updates {
        let head_commit = match &update.new {
            Some(sha) => {
                let dir = git_dir.to_owned();
                let sha = sha.clone();
                tokio::task::spawn_blocking(move || kibotos_git::head_commit(&dir, &sha))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
            }
            None => None,
        };
        let payload = Payload {
            repository: repository.clone(),
            sender: sender.clone(),
            subject: Subject::Push {
                r#ref: update.name.clone(),
                before: update.old.clone(),
                after: update.new.clone(),
                head_commit,
            },
        };
        webhooks::enqueue(&mut conn, &payload).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{HeaderMap as AxumHeaders, StatusCode};
    use axum::routing::post;

    use super::*;

    #[test]
    fn signatures_match_a_fixed_hmac_sha256_vector() {
        assert_eq!(
            sign("key", b"The quick brown fox jumps over the lazy dog"),
            "sha256=f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
    }

    type Seen = Arc<Mutex<Vec<(AxumHeaders, Bytes)>>>;

    async fn receiver(status: StatusCode, reply: &'static str) -> (SocketAddr, Seen) {
        let seen: Seen = Arc::default();
        let router = Router::new().route(
            "/hook",
            post({
                let seen = seen.clone();
                move |headers: AxumHeaders, body: Bytes| async move {
                    seen.lock().unwrap().push((headers, body));
                    (status, reply)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (addr, seen)
    }

    fn claimed(url: String) -> Claimed {
        Claimed {
            id: 1,
            webhook_id: 2,
            guid: "6f1c9a52-6d2e-4bb4-9f5b-1b9d3f8a2c10".into(),
            event: HookEvent::Ping,
            attempts: 1,
            url,
            secret: "0123456789abcdef".into(),
            payload: serde_json::json!({ "hook_id": 2 }),
        }
    }

    #[tokio::test]
    async fn a_delivery_is_signed_and_its_response_kept() {
        let (addr, seen) = receiver(StatusCode::OK, "thanks").await;
        let outbound = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]);
        let outcome = deliver(&outbound, &claimed(format!("http://{addr}/hook"))).await;
        assert!(outcome.succeeded(), "{outcome:?}");
        let response = outcome.response.unwrap();
        assert_eq!((response.status, response.body.as_str()), (200, "thanks"));
        let seen = seen.lock().unwrap();
        let (headers, body) = &seen[0];
        assert_eq!(body.as_ref(), br#"{"hook_id":2}"#);
        assert_eq!(
            headers[SIGNATURE_HEADER],
            sign("0123456789abcdef", body).as_str()
        );
        assert_eq!(headers[EVENT_HEADER], "ping");
        assert_eq!(
            headers[DELIVERY_HEADER],
            "6f1c9a52-6d2e-4bb4-9f5b-1b9d3f8a2c10"
        );
        assert_eq!(headers["user-agent"], "kibotos-hookshot");
        assert_eq!(headers["content-type"], "application/json");
        assert_eq!(
            outcome.headers[SIGNATURE_HEADER],
            headers[SIGNATURE_HEADER].to_str().unwrap()
        );
    }

    #[tokio::test]
    async fn a_receiver_outside_the_allow_list_is_refused_before_connecting() {
        let (addr, seen) = receiver(StatusCode::OK, "").await;
        let outcome = deliver(
            &Outbound::new(Vec::new()),
            &claimed(format!("http://{addr}/hook")),
        )
        .await;
        assert!(!outcome.succeeded());
        assert!(outcome.error.unwrap().contains("loopback"));
        let by_name = deliver(
            &Outbound::new(Vec::new()),
            &claimed(format!("http://localhost:{}/hook", addr.port())),
        )
        .await;
        assert_eq!(
            by_name.error.as_deref(),
            Some("refused: localhost resolves to an address that is not allowed")
        );
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn errors_and_long_responses_are_recorded() {
        let (addr, _) = receiver(StatusCode::INTERNAL_SERVER_ERROR, "no").await;
        let outbound = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]);
        let outcome = deliver(&outbound, &claimed(format!("http://{addr}/hook"))).await;
        assert!(!outcome.succeeded());
        assert_eq!(outcome.response.unwrap().status, 500);

        let long: &'static str = Box::leak("x".repeat(MAX_RESPONSE + 10).into_boxed_str());
        let (addr, _) = receiver(StatusCode::OK, long).await;
        let outcome = deliver(&outbound, &claimed(format!("http://{addr}/hook"))).await;
        let response = outcome.response.unwrap();
        assert!(response.truncated);
        assert_eq!(response.body.len(), MAX_RESPONSE);

        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let outcome = deliver(&outbound, &claimed(format!("http://{closed}/hook"))).await;
        assert_eq!(outcome.error.as_deref(), Some("could not connect"));
    }
}
