use kibotos_core::webhook::{
    CommentRef, DISABLE_AFTER, DeliveryStatus, HookAction, HookEvent, IssueRef, MAX_TEXT, Payload,
    PipelineRef, PullRef, Repository, Sender, Subject, Thread, retry_after,
};
use serde::Serialize;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgConnection, PgPool, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{Error, offset, parse};

pub const PAGE_SIZE: i64 = 30;
const LEASE_SECS: i64 = 60;
const KEEP_DAYS: i64 = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Webhook {
    pub id: i64,
    pub url: String,
    pub events: Vec<HookEvent>,
    pub active: bool,
    #[schema(required = true)]
    pub disabled_reason: Option<String>,
    pub failures: i32,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[schema(required = true)]
    pub last_delivery: Option<DeliverySummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct DeliverySummary {
    pub id: i64,
    pub guid: String,
    pub event: HookEvent,
    #[schema(required = true)]
    pub action: Option<String>,
    pub status: DeliveryStatus,
    pub attempts: i32,
    #[schema(required = true)]
    pub response_status: Option<i32>,
    #[schema(required = true)]
    pub duration_ms: Option<i32>,
    #[schema(required = true)]
    pub redelivery_of: Option<i64>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Delivery {
    #[serde(flatten)]
    pub summary: DeliverySummary,
    #[serde(with = "time::serde::rfc3339")]
    pub next_attempt_at: OffsetDateTime,
    pub request: SentRequest,
    #[schema(required = true)]
    pub response: Option<Received>,
    #[schema(required = true)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SentRequest {
    /// Null until the first attempt
    #[schema(required = true, value_type = Option<HashMap<String, String>>)]
    pub headers: Option<Value>,
    pub body: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Received {
    pub status: i32,
    #[schema(value_type = HashMap<String, String>)]
    pub headers: Value,
    pub body: String,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct Claimed {
    pub id: i64,
    pub webhook_id: i64,
    pub guid: String,
    pub event: HookEvent,
    pub attempts: i32,
    pub url: String,
    pub secret: String,
    pub payload: Value,
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub headers: Value,
    pub response: Option<Received>,
    pub error: Option<String>,
    pub duration_ms: i32,
}

impl Outcome {
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.error.is_none()
            && self
                .response
                .as_ref()
                .is_some_and(|response| (200..300).contains(&response.status))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewHook<'a> {
    pub repo_id: i64,
    pub url: &'a str,
    pub events: &'a [HookEvent],
    pub secret: &'a str,
    pub active: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HookPatch<'a> {
    pub url: Option<&'a str>,
    pub events: Option<&'a [HookEvent]>,
    pub secret: Option<&'a str>,
    pub active: Option<bool>,
}

impl FromRow<'_, PgRow> for DeliverySummary {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let event: String = row.try_get("event")?;
        let status: String = row.try_get("status")?;
        Ok(Self {
            id: row.try_get("id")?,
            guid: row.try_get("guid")?,
            event: parse("event", &event)?,
            action: row.try_get("action")?,
            status: parse("status", &status)?,
            attempts: row.try_get("attempts")?,
            response_status: row.try_get("response_status")?,
            duration_ms: row.try_get("duration_ms")?,
            redelivery_of: row.try_get("redelivery_of")?,
            created_at: row.try_get("created_at")?,
            finished_at: row.try_get("finished_at")?,
        })
    }
}

impl FromRow<'_, PgRow> for Delivery {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let status: Option<i32> = row.try_get("response_status")?;
        let response = match status {
            Some(status) => Some(Received {
                status,
                headers: row
                    .try_get::<Option<Value>, _>("response_headers")?
                    .unwrap_or(Value::Null),
                body: row
                    .try_get::<Option<String>, _>("response_body")?
                    .unwrap_or_default(),
                truncated: row
                    .try_get::<Option<bool>, _>("response_truncated")?
                    .unwrap_or(false),
            }),
            None => None,
        };
        Ok(Self {
            summary: DeliverySummary::from_row(row)?,
            next_attempt_at: row.try_get("next_attempt_at")?,
            request: SentRequest {
                headers: row.try_get("request_headers")?,
                body: row.try_get("payload")?,
            },
            response,
            error: row.try_get("error")?,
        })
    }
}

impl FromRow<'_, PgRow> for Claimed {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let event: String = row.try_get("event")?;
        Ok(Self {
            id: row.try_get("id")?,
            webhook_id: row.try_get("webhook_id")?,
            guid: row.try_get("guid")?,
            event: parse("event", &event)?,
            attempts: row.try_get("attempts")?,
            url: row.try_get("url")?,
            secret: row.try_get("secret")?,
            payload: row.try_get("payload")?,
        })
    }
}

macro_rules! summary_columns {
    () => {
        "d.id, d.guid::text as guid, d.event, d.action, d.status, d.attempts, d.response_status,
        d.duration_ms, d.redelivery_of, d.created_at, d.finished_at"
    };
}

struct HookRow {
    id: i64,
    url: String,
    events: Vec<HookEvent>,
    active: bool,
    disabled_reason: Option<String>,
    failures: i32,
    created_at: OffsetDateTime,
}

impl FromRow<'_, PgRow> for HookRow {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let events: Vec<String> = row.try_get("events")?;
        Ok(Self {
            id: row.try_get("id")?,
            url: row.try_get("url")?,
            events: events
                .iter()
                .map(|event| parse("events", event))
                .collect::<Result<_, _>>()?,
            active: row.try_get("active")?,
            disabled_reason: row.try_get("disabled_reason")?,
            failures: row.try_get("failures")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

macro_rules! hook_columns {
    () => {
        "id, url, events, active, disabled_reason, failures, created_at"
    };
}

async fn with_last(pool: &PgPool, rows: Vec<HookRow>) -> Result<Vec<Webhook>, Error> {
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let last: Vec<(i64, DeliverySummary)> = sqlx::query(concat!(
        "select distinct on (d.webhook_id) d.webhook_id, ",
        summary_columns!(),
        " from webhook_deliveries d where d.webhook_id = any($1) order by d.webhook_id, d.id desc"
    ))
    .bind(&ids)
    .try_map(|row: PgRow| Ok((row.try_get("webhook_id")?, DeliverySummary::from_row(&row)?)))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Webhook {
            last_delivery: last
                .iter()
                .find(|(hook, _)| *hook == row.id)
                .map(|(_, summary)| summary.clone()),
            id: row.id,
            url: row.url,
            events: row.events,
            active: row.active,
            disabled_reason: row.disabled_reason,
            failures: row.failures,
            created_at: row.created_at,
        })
        .collect())
}

fn event_names(events: &[HookEvent]) -> Vec<&'static str> {
    events.iter().map(|event| event.as_str()).collect()
}

pub async fn create(pool: &PgPool, hook: NewHook<'_>) -> Result<Webhook, Error> {
    let row: HookRow = sqlx::query_as(concat!(
        "insert into webhooks (repo_id, url, events, secret, active) values ($1, $2, $3, $4, $5)
        returning ",
        hook_columns!()
    ))
    .bind(hook.repo_id)
    .bind(hook.url)
    .bind(event_names(hook.events))
    .bind(hook.secret)
    .bind(hook.active)
    .fetch_one(pool)
    .await?;
    Ok(with_last(pool, vec![row]).await?.remove(0))
}

pub async fn list(pool: &PgPool, repo_id: i64) -> Result<Vec<Webhook>, Error> {
    let rows = sqlx::query_as(concat!(
        "select ",
        hook_columns!(),
        " from webhooks where repo_id = $1 order by id"
    ))
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    with_last(pool, rows).await
}

pub async fn find(pool: &PgPool, repo_id: i64, id: i64) -> Result<Option<Webhook>, Error> {
    let row = sqlx::query_as(concat!(
        "select ",
        hook_columns!(),
        " from webhooks where repo_id = $1 and id = $2"
    ))
    .bind(repo_id)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => Ok(with_last(pool, vec![row]).await?.pop()),
        None => Ok(None),
    }
}

pub async fn update(
    pool: &PgPool,
    repo_id: i64,
    id: i64,
    patch: HookPatch<'_>,
) -> Result<Option<Webhook>, Error> {
    let mut tx = pool.begin().await?;
    let row: Option<HookRow> = sqlx::query_as(concat!(
        "update webhooks set
            url = coalesce($3, url),
            events = coalesce($4, events),
            secret = coalesce($5, secret),
            active = coalesce($6, active),
            failures = case when $6 then 0 else failures end,
            disabled_reason = case when $6 is null then disabled_reason end,
            updated_at = now()
        where repo_id = $1 and id = $2
        returning ",
        hook_columns!()
    ))
    .bind(repo_id)
    .bind(id)
    .bind(patch.url)
    .bind(patch.events.map(event_names))
    .bind(patch.secret)
    .bind(patch.active)
    .fetch_optional(&mut *tx)
    .await?;
    if row.as_ref().is_some_and(|row| !row.active) {
        cancel_pending(&mut tx, id, "the webhook was deactivated").await?;
    }
    tx.commit().await?;
    match row {
        Some(row) => Ok(with_last(pool, vec![row]).await?.pop()),
        None => Ok(None),
    }
}

pub async fn delete(pool: &PgPool, repo_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from webhooks where repo_id = $1 and id = $2")
        .bind(repo_id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

async fn cancel_pending(conn: &mut PgConnection, hook: i64, reason: &str) -> Result<(), Error> {
    sqlx::query(
        "update webhook_deliveries set status = 'failed', finished_at = now(), error = $2
        where webhook_id = $1 and status = 'pending'",
    )
    .bind(hook)
    .bind(reason)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn subscribed(
    conn: &mut PgConnection,
    repo_id: i64,
    event: HookEvent,
) -> Result<bool, Error> {
    let (found,): (bool,) = sqlx::query_as(
        "select exists (select 1 from webhooks where repo_id = $1 and active and $2 = any(events))",
    )
    .bind(repo_id)
    .bind(event.as_str())
    .fetch_one(conn)
    .await?;
    Ok(found)
}

pub async fn enqueue(conn: &mut PgConnection, payload: &Payload) -> Result<u64, Error> {
    let event = payload.subject.event();
    let done = sqlx::query(
        "insert into webhook_deliveries (webhook_id, event, action, payload)
        select id, $2, $3, $4 from webhooks where repo_id = $1 and active and $2 = any(events)
        for share",
    )
    .bind(payload.repository.id)
    .bind(event.as_str())
    .bind(payload.subject.action().map(HookAction::as_str))
    .bind(sqlx::types::Json(payload))
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

pub async fn ping(
    pool: &PgPool,
    repo_id: i64,
    hook: i64,
    sender: Option<Sender>,
) -> Result<Option<DeliverySummary>, Error> {
    let mut tx = pool.begin().await?;
    let found: Option<(bool,)> =
        sqlx::query_as("select active from webhooks where repo_id = $1 and id = $2 for share")
            .bind(repo_id)
            .bind(hook)
            .fetch_optional(&mut *tx)
            .await?;
    match found {
        None => return Ok(None),
        Some((false,)) => return Err(Error::HookDisabled),
        Some((true,)) => {}
    }
    let Some(repository) = repository(&mut tx, repo_id).await? else {
        return Ok(None);
    };
    let payload = Payload {
        repository,
        sender,
        subject: Subject::Ping { hook_id: hook },
    };
    let summary = sqlx::query_as(concat!(
        "with d as (
            insert into webhook_deliveries (webhook_id, event, payload) values ($1, 'ping', $2)
            returning *
        )
        select ",
        summary_columns!(),
        " from d"
    ))
    .bind(hook)
    .bind(sqlx::types::Json(&payload))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(summary))
}

pub async fn redeliver(
    pool: &PgPool,
    hook: i64,
    id: i64,
) -> Result<Option<DeliverySummary>, Error> {
    let mut tx = pool.begin().await?;
    let found: Option<(bool,)> =
        sqlx::query_as("select active from webhooks where id = $1 for share")
            .bind(hook)
            .fetch_optional(&mut *tx)
            .await?;
    match found {
        None => return Ok(None),
        Some((false,)) => return Err(Error::HookDisabled),
        Some((true,)) => {}
    }
    let summary = sqlx::query_as(concat!(
        "with d as (
            insert into webhook_deliveries (webhook_id, event, action, payload, redelivery_of)
            select webhook_id, event, action, payload, id from webhook_deliveries
            where webhook_id = $1 and id = $2
            returning *
        )
        select ",
        summary_columns!(),
        " from d"
    ))
    .bind(hook)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(summary)
}

pub async fn deliveries(
    pool: &PgPool,
    hook: i64,
    page: i64,
) -> Result<(Vec<DeliverySummary>, bool), Error> {
    let mut found: Vec<DeliverySummary> = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        " from webhook_deliveries d where d.webhook_id = $1 order by d.id desc limit $2 offset $3"
    ))
    .bind(hook)
    .bind(PAGE_SIZE + 1)
    .bind(offset(page, PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    let more = found.len() > usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
    found.truncate(usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX));
    Ok((found, more))
}

pub async fn delivery(pool: &PgPool, hook: i64, id: i64) -> Result<Option<Delivery>, Error> {
    let found = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        ", d.next_attempt_at, d.payload, d.request_headers, d.response_status, d.response_headers,
        d.response_body, d.response_truncated, d.error
        from webhook_deliveries d where d.webhook_id = $1 and d.id = $2"
    ))
    .bind(hook)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(found)
}

pub async fn claim(pool: &PgPool, limit: i64) -> Result<Vec<Claimed>, Error> {
    let claimed = sqlx::query_as(
        "update webhook_deliveries d set
            status = 'delivering',
            attempts = d.attempts + 1,
            lease_expires_at = now() + make_interval(secs => $2)
        from webhooks w
        where w.id = d.webhook_id and d.id in (
            select id from webhook_deliveries
            where status = 'pending' and next_attempt_at <= now()
            order by next_attempt_at, id
            limit $1
            for update skip locked
        )
        returning d.id, d.webhook_id, d.guid::text as guid, d.event, d.attempts, w.url, w.secret,
            d.payload",
    )
    .bind(limit)
    .bind(LEASE_SECS)
    .fetch_all(pool)
    .await?;
    Ok(claimed)
}

pub async fn record(pool: &PgPool, claimed: &Claimed, outcome: &Outcome) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    finish(&mut tx, claimed.id, claimed.attempts, outcome).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn expire(pool: &PgPool) -> Result<u64, Error> {
    let mut tx = pool.begin().await?;
    let expired: Vec<(i64, i32)> = sqlx::query_as(
        "select id, attempts from webhook_deliveries
        where status = 'delivering' and lease_expires_at < now()
        for update skip locked",
    )
    .fetch_all(&mut *tx)
    .await?;
    let outcome = Outcome {
        error: Some("the delivery did not finish within its lease".to_owned()),
        ..Outcome::default()
    };
    for (id, attempts) in &expired {
        finish(&mut tx, *id, *attempts, &outcome).await?;
    }
    tx.commit().await?;
    Ok(u64::try_from(expired.len()).unwrap_or(u64::MAX))
}

async fn finish(
    conn: &mut PgConnection,
    id: i64,
    attempts: i32,
    outcome: &Outcome,
) -> Result<(), Error> {
    let Some((active,)): Option<(bool,)> = sqlx::query_as(
        "select w.active from webhooks w join webhook_deliveries d on d.webhook_id = w.id
        where d.id = $1
        for no key update of w",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(());
    };
    let succeeded = outcome.succeeded();
    let retry = (!succeeded && active)
        .then(|| u32::try_from(attempts).ok().and_then(retry_after))
        .flatten()
        .map(|wait| i64::try_from(wait.as_secs()).unwrap_or(i64::MAX));
    let status = match (succeeded, retry) {
        (true, _) => DeliveryStatus::Succeeded,
        (false, Some(_)) => DeliveryStatus::Pending,
        (false, None) => DeliveryStatus::Failed,
    };
    let response = outcome.response.as_ref();
    let hook: Option<(i64,)> = sqlx::query_as(
        "update webhook_deliveries set
            status = $3,
            lease_expires_at = null,
            next_attempt_at = case when $4::bigint is null then next_attempt_at
                else now() + make_interval(secs => $4) end,
            finished_at = case when $3 in ('succeeded', 'failed') then now() end,
            request_headers = $5, response_status = $6, response_headers = $7,
            response_body = $8, response_truncated = $9, error = $10, duration_ms = $11
        where id = $1 and status = 'delivering' and attempts = $2
        returning webhook_id",
    )
    .bind(id)
    .bind(attempts)
    .bind(status.as_str())
    .bind(retry)
    .bind(&outcome.headers)
    .bind(response.map(|response| response.status))
    .bind(response.map(|response| &response.headers))
    .bind(response.map(|response| &response.body))
    .bind(response.map(|response| response.truncated))
    .bind(&outcome.error)
    .bind(outcome.duration_ms)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((hook,)) = hook.filter(|_| active) else {
        return Ok(());
    };
    match status {
        DeliveryStatus::Succeeded => {
            sqlx::query("update webhooks set failures = 0 where id = $1")
                .bind(hook)
                .execute(&mut *conn)
                .await?;
        }
        DeliveryStatus::Failed => {
            let (failures,): (i32,) = sqlx::query_as(
                "update webhooks set failures = failures + 1 where id = $1 returning failures",
            )
            .bind(hook)
            .fetch_one(&mut *conn)
            .await?;
            if failures >= DISABLE_AFTER {
                sqlx::query(
                    "update webhooks set active = false, updated_at = now(),
                        disabled_reason = $2
                    where id = $1",
                )
                .bind(hook)
                .bind(format!(
                    "disabled after {failures} failed deliveries in a row"
                ))
                .execute(&mut *conn)
                .await?;
                cancel_pending(conn, hook, "the webhook was disabled").await?;
            }
        }
        DeliveryStatus::Pending | DeliveryStatus::Delivering => {}
    }
    Ok(())
}

pub async fn prune(pool: &PgPool) -> Result<u64, Error> {
    let done = sqlx::query(
        "delete from webhook_deliveries
        where finished_at < now() - make_interval(days => $1::int)",
    )
    .bind(i32::try_from(KEEP_DAYS).unwrap_or(30))
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

pub async fn repository(
    conn: &mut PgConnection,
    repo_id: i64,
) -> Result<Option<Repository>, Error> {
    let found: Option<(i64, String, String, String)> = sqlx::query_as(
        "select r.id, o.name, r.name, r.visibility from repos r join owners o on o.id = r.owner_id
        where r.id = $1",
    )
    .bind(repo_id)
    .fetch_optional(conn)
    .await?;
    found
        .map(|(id, owner, name, visibility)| {
            Ok(Repository {
                id,
                full_name: format!("{owner}/{name}"),
                visibility: parse("visibility", &visibility)?,
                owner,
                name,
            })
        })
        .transpose()
}

pub async fn user(conn: &mut PgConnection, id: i64) -> Result<Option<Sender>, Error> {
    let found: Option<(String,)> = sqlx::query_as("select name from owners where id = $1")
        .bind(id)
        .fetch_optional(conn)
        .await?;
    Ok(found.map(|(username,)| Sender::User { username }))
}

async fn notify(
    conn: &mut PgConnection,
    repo_id: i64,
    sender: Option<Sender>,
    subject: Subject,
) -> Result<(), Error> {
    let Some(repository) = repository(&mut *conn, repo_id).await? else {
        return Ok(());
    };
    enqueue(
        conn,
        &Payload {
            repository,
            sender,
            subject,
        },
    )
    .await?;
    Ok(())
}

async fn sender(conn: &mut PgConnection, actor: Option<i64>) -> Result<Option<Sender>, Error> {
    match actor {
        Some(id) => user(conn, id).await,
        None => Ok(None),
    }
}

macro_rules! hooked {
    ($repo:literal, $event:literal) => {
        concat!(
            " and exists (select 1 from webhooks w where w.repo_id = ",
            $repo,
            " and w.active and '",
            $event,
            "' = any(w.events))"
        )
    };
}

pub(crate) async fn issue(
    conn: &mut PgConnection,
    id: i64,
    action: HookAction,
    actor: i64,
) -> Result<(), Error> {
    let found: Option<(i64, i64, String, String, String, Option<String>)> =
        sqlx::query_as(concat!(
            "select i.repo_id, i.number, i.title, left(i.body, $2), i.state, o.name from issues i
            left join owners o on o.id = i.author_id
            where i.id = $1",
            hooked!("i.repo_id", "issue")
        ))
        .bind(id)
        .bind(MAX_TEXT)
        .fetch_optional(&mut *conn)
        .await?;
    let Some((repo_id, number, title, body, state, author)) = found else {
        return Ok(());
    };
    let issue = IssueRef {
        number,
        title,
        body,
        state: parse("state", &state)?,
        author,
    };
    let sender = sender(&mut *conn, Some(actor)).await?;
    notify(conn, repo_id, sender, Subject::Issue { action, issue }).await
}

pub(crate) async fn pull(
    conn: &mut PgConnection,
    id: i64,
    action: HookAction,
    actor: Option<i64>,
) -> Result<(), Error> {
    let found: Option<PullRow> = sqlx::query_as(concat!(
        "select p.repo_id, p.number, p.title, left(p.body, $2) as body, p.state, p.source_branch,
            p.target_branch, p.head_sha, p.merge_sha, o.name as author
        from pull_requests p left join owners o on o.id = p.author_id
        where p.id = $1",
        hooked!("p.repo_id", "pull_request")
    ))
    .bind(id)
    .bind(MAX_TEXT)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = found else {
        return Ok(());
    };
    let pull_request = PullRef {
        number: row.number,
        title: row.title,
        body: row.body,
        state: parse("state", &row.state)?,
        source_branch: row.source_branch,
        target_branch: row.target_branch,
        head_sha: row.head_sha,
        merge_sha: row.merge_sha,
        author: row.author,
    };
    let sender = sender(&mut *conn, actor).await?;
    notify(
        conn,
        row.repo_id,
        sender,
        Subject::PullRequest {
            action,
            pull_request,
        },
    )
    .await
}

#[derive(FromRow)]
struct PullRow {
    repo_id: i64,
    number: i64,
    title: String,
    body: String,
    state: String,
    source_branch: String,
    target_branch: String,
    head_sha: String,
    merge_sha: Option<String>,
    author: Option<String>,
}

pub(crate) async fn comment(
    conn: &mut PgConnection,
    on: Thread,
    comment_id: i64,
    actor: i64,
) -> Result<(), Error> {
    let sql = match on {
        Thread::Issue => concat!(
            "select t.repo_id, t.number, left(c.body, $2), o.name from issue_comments c
            join issues t on t.id = c.issue_id left join owners o on o.id = c.author_id
            where c.id = $1",
            hooked!("t.repo_id", "comment")
        ),
        Thread::PullRequest => concat!(
            "select t.repo_id, t.number, left(c.body, $2), o.name from pr_comments c
            join pull_requests t on t.id = c.pr_id left join owners o on o.id = c.author_id
            where c.id = $1",
            hooked!("t.repo_id", "comment")
        ),
    };
    let found: Option<(i64, i64, String, Option<String>)> = sqlx::query_as(sql)
        .bind(comment_id)
        .bind(MAX_TEXT)
        .fetch_optional(&mut *conn)
        .await?;
    let Some((repo_id, number, body, author)) = found else {
        return Ok(());
    };
    let comment = CommentRef {
        id: comment_id,
        body,
        author,
        on,
        number,
    };
    let sender = sender(&mut *conn, Some(actor)).await?;
    notify(
        conn,
        repo_id,
        sender,
        Subject::Comment {
            action: HookAction::Created,
            comment,
        },
    )
    .await
}

pub(crate) async fn pipeline(conn: &mut PgConnection, id: i64) -> Result<(), Error> {
    let found: Option<(i64, String, String, String, String, Option<i64>)> = sqlx::query_as(
        "select repo_id, ref, commit_sha, status, trigger, actor_id from pipelines where id = $1",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((repo_id, r#ref, commit_sha, status, trigger, actor)) = found else {
        return Ok(());
    };
    if !subscribed(&mut *conn, repo_id, HookEvent::Pipeline).await? {
        return Ok(());
    }
    let pipeline = PipelineRef {
        id,
        r#ref,
        commit_sha,
        status: parse("status", &status)?,
        trigger: parse("trigger", &trigger)?,
    };
    let sender = sender(&mut *conn, actor).await?;
    notify(
        conn,
        repo_id,
        sender,
        Subject::Pipeline {
            action: HookAction::Completed,
            pipeline,
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use kibotos_core::IssueState;
    use kibotos_core::Visibility;
    use kibotos_core::webhook::IssueRef;

    use super::*;
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::fixture;

    async fn repo(pool: &PgPool, owner: i64, name: &str) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner,
                name,
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap()
    }

    async fn hook(pool: &PgPool, repo: &Repo, events: &[HookEvent], active: bool) -> Webhook {
        create(
            pool,
            NewHook {
                repo_id: repo.id,
                url: "https://hooks.example.com/in",
                events,
                secret: "0123456789abcdef",
                active,
            },
        )
        .await
        .unwrap()
    }

    fn payload(repo: &Repo) -> Payload {
        Payload {
            repository: Repository {
                id: repo.id,
                owner: repo.owner.clone(),
                name: repo.name.clone(),
                full_name: format!("{}/{}", repo.owner, repo.name),
                visibility: repo.visibility,
            },
            sender: None,
            subject: Subject::Issue {
                action: HookAction::Opened,
                issue: IssueRef {
                    number: 1,
                    title: "t".into(),
                    body: String::new(),
                    state: IssueState::Open,
                    author: None,
                },
            },
        }
    }

    async fn queued(pool: &PgPool, repo: &Repo) -> u64 {
        let mut conn = pool.acquire().await.unwrap();
        enqueue(&mut conn, &payload(repo)).await.unwrap()
    }

    fn failed(error: &str) -> Outcome {
        Outcome {
            error: Some(error.to_owned()),
            ..Outcome::default()
        }
    }

    fn answered(status: i32) -> Outcome {
        Outcome {
            headers: serde_json::json!({ "x-kibotos-event": "issue" }),
            response: Some(Received {
                status,
                headers: serde_json::json!({}),
                body: "ok".into(),
                truncated: false,
            }),
            error: None,
            duration_ms: 12,
        }
    }

    async fn due_now(pool: &PgPool) {
        sqlx::query(
            "update webhook_deliveries set next_attempt_at = now() where status = 'pending'",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    #[sqlx::test]
    async fn enqueue_picks_only_active_hooks_subscribed_to_the_event(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let other = repo(&pool, alice.id, "other").await;
        let wanted = hook(&pool, &app, &[HookEvent::Issue, HookEvent::Push], true).await;
        hook(&pool, &app, &[HookEvent::Push], true).await;
        hook(&pool, &app, &[HookEvent::Issue], false).await;
        hook(&pool, &other, &[HookEvent::Issue], true).await;
        assert_eq!(queued(&pool, &app).await, 1);
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            subscribed(&mut conn, app.id, HookEvent::Issue)
                .await
                .unwrap()
        );
        assert!(
            !subscribed(&mut conn, app.id, HookEvent::Comment)
                .await
                .unwrap()
        );
        let (listed, more) = deliveries(&pool, wanted.id, 1).await.unwrap();
        assert!(!more);
        assert_eq!(
            (
                listed[0].event,
                listed[0].action.as_deref(),
                listed[0].status
            ),
            (HookEvent::Issue, Some("opened"), DeliveryStatus::Pending)
        );
        let shown = list(&pool, app.id).await.unwrap();
        assert_eq!(shown[0].last_delivery.as_ref(), Some(&listed[0]));
        assert_eq!(shown[1].last_delivery, None);
        let detail = delivery(&pool, wanted.id, listed[0].id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            detail.request.body,
            serde_json::to_value(payload(&app)).unwrap()
        );
        assert_eq!((detail.request.headers, detail.response), (None, None));
    }

    #[sqlx::test]
    async fn concurrent_claims_never_share_a_delivery(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        hook(&pool, &app, &[HookEvent::Issue], true).await;
        for _ in 0..20 {
            queued(&pool, &app).await;
        }
        let (one, two) = tokio::join!(claim(&pool, 8), claim(&pool, 8));
        let (one, two) = (one.unwrap(), two.unwrap());
        assert_eq!(one.len() + two.len(), 16);
        assert!(one.iter().all(|a| two.iter().all(|b| a.id != b.id)));
        assert!(one.iter().all(|claimed| claimed.attempts == 1));
        assert_eq!(one[0].secret, "0123456789abcdef");
        assert_eq!(claim(&pool, 8).await.unwrap().len(), 4);
        assert_eq!(claim(&pool, 8).await.unwrap().len(), 0);
    }

    #[sqlx::test]
    async fn failures_back_off_then_fail_and_success_resets_the_count(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Issue], true).await;
        queued(&pool, &app).await;
        for attempt in 1..=6 {
            let [claimed] = claim(&pool, 8).await.unwrap().try_into().unwrap();
            assert_eq!(claimed.attempts, attempt);
            record(&pool, &claimed, &answered(500)).await.unwrap();
            let shown = delivery(&pool, target.id, claimed.id)
                .await
                .unwrap()
                .unwrap();
            if attempt < 6 {
                assert_eq!(shown.summary.status, DeliveryStatus::Pending);
                assert!(shown.next_attempt_at > OffsetDateTime::now_utc());
                assert!(claim(&pool, 8).await.unwrap().is_empty(), "not due yet");
                due_now(&pool).await;
            } else {
                assert_eq!(shown.summary.status, DeliveryStatus::Failed);
                assert!(shown.summary.finished_at.is_some());
                assert_eq!(shown.response.unwrap().status, 500);
            }
        }
        assert_eq!(
            find(&pool, app.id, target.id)
                .await
                .unwrap()
                .unwrap()
                .failures,
            1
        );
        queued(&pool, &app).await;
        let [claimed] = claim(&pool, 8).await.unwrap().try_into().unwrap();
        record(&pool, &claimed, &answered(204)).await.unwrap();
        let hook = find(&pool, app.id, target.id).await.unwrap().unwrap();
        assert_eq!(hook.failures, 0);
        assert_eq!(
            hook.last_delivery.unwrap().status,
            DeliveryStatus::Succeeded
        );
        record(&pool, &claimed, &failed("late")).await.unwrap();
        let shown = delivery(&pool, target.id, claimed.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            shown.summary.status,
            DeliveryStatus::Succeeded,
            "a stale record is ignored"
        );
    }

    #[sqlx::test]
    async fn ten_failed_deliveries_in_a_row_disable_the_hook_and_fail_its_queue(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Issue], true).await;
        sqlx::query("update webhooks set failures = 9 where id = $1")
            .bind(target.id)
            .execute(&pool)
            .await
            .unwrap();
        queued(&pool, &app).await;
        let [claimed] = claim(&pool, 1).await.unwrap().try_into().unwrap();
        queued(&pool, &app).await;
        sqlx::query("update webhook_deliveries set attempts = 6 where id = $1")
            .bind(claimed.id)
            .execute(&pool)
            .await
            .unwrap();
        let last = Claimed {
            attempts: 6,
            ..claimed
        };
        record(&pool, &last, &failed("connection refused"))
            .await
            .unwrap();
        let disabled = find(&pool, app.id, target.id).await.unwrap().unwrap();
        assert!(!disabled.active);
        assert_eq!(disabled.failures, 10);
        assert!(disabled.disabled_reason.is_some());
        let (rows, _) = deliveries(&pool, target.id, 1).await.unwrap();
        assert!(rows.iter().all(|row| row.status == DeliveryStatus::Failed));
        assert_eq!(queued(&pool, &app).await, 0, "a disabled hook gets nothing");
        assert!(matches!(
            redeliver(&pool, target.id, last.id).await,
            Err(Error::HookDisabled)
        ));
        assert!(matches!(
            ping(&pool, app.id, target.id, None).await,
            Err(Error::HookDisabled)
        ));

        let back = update(
            &pool,
            app.id,
            target.id,
            HookPatch {
                active: Some(true),
                ..HookPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (back.active, back.failures, back.disabled_reason),
            (true, 0, None)
        );
        let again = redeliver(&pool, target.id, last.id).await.unwrap().unwrap();
        assert_eq!(
            (again.redelivery_of, again.status),
            (Some(last.id), DeliveryStatus::Pending)
        );
        assert_ne!(again.guid, last.guid);
        let pinged = ping(&pool, app.id, target.id, None).await.unwrap().unwrap();
        assert_eq!(pinged.event, HookEvent::Ping);
        assert!(
            ping(&pool, app.id, target.id + 1, None)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[sqlx::test]
    async fn an_expired_lease_counts_as_a_failed_attempt(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Issue], true).await;
        queued(&pool, &app).await;
        let [claimed] = claim(&pool, 1).await.unwrap().try_into().unwrap();
        assert_eq!(expire(&pool).await.unwrap(), 0);
        sqlx::query("update webhook_deliveries set lease_expires_at = now() - interval '1 second'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(expire(&pool).await.unwrap(), 1);
        let shown = delivery(&pool, target.id, claimed.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shown.summary.status, DeliveryStatus::Pending);
        assert!(shown.error.unwrap().contains("lease"));
    }

    #[sqlx::test]
    async fn deactivating_cancels_pending_and_prune_drops_old_finished_rows(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Issue], true).await;
        queued(&pool, &app).await;
        update(
            &pool,
            app.id,
            target.id,
            HookPatch {
                active: Some(false),
                url: Some("https://other.example.com/"),
                ..HookPatch::default()
            },
        )
        .await
        .unwrap();
        let (rows, _) = deliveries(&pool, target.id, 1).await.unwrap();
        assert_eq!(rows[0].status, DeliveryStatus::Failed);
        assert_eq!(prune(&pool).await.unwrap(), 0);
        sqlx::query("update webhook_deliveries set finished_at = now() - interval '31 days'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(prune(&pool).await.unwrap(), 1);
        assert!(
            update(&pool, app.id, target.id + 1, HookPatch::default())
                .await
                .unwrap()
                .is_none()
        );
        assert!(delete(&pool, app.id, target.id).await.unwrap());
        assert!(!delete(&pool, app.id, target.id).await.unwrap());
    }

    fn off() -> HookPatch<'static> {
        HookPatch {
            active: Some(false),
            ..HookPatch::default()
        }
    }

    #[sqlx::test]
    async fn a_delivery_in_flight_when_its_hook_is_deactivated_fails_instead_of_retrying(
        pool: PgPool,
    ) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Issue], true).await;
        queued(&pool, &app).await;
        let [claimed] = claim(&pool, 8).await.unwrap().try_into().unwrap();
        update(&pool, app.id, target.id, off()).await.unwrap();
        record(&pool, &claimed, &failed("could not connect"))
            .await
            .unwrap();
        due_now(&pool).await;
        assert!(claim(&pool, 8).await.unwrap().is_empty());
        let shown = delivery(&pool, target.id, claimed.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shown.summary.status, DeliveryStatus::Failed);
        assert!(shown.summary.finished_at.is_some());
        assert_eq!(shown.error.as_deref(), Some("could not connect"));
        let hook = find(&pool, app.id, target.id).await.unwrap().unwrap();
        assert_eq!(
            (hook.failures, hook.disabled_reason),
            (0, None),
            "a deactivated hook's failure count stays put"
        );
    }

    #[sqlx::test]
    async fn an_auto_disable_fails_sibling_deliveries_still_in_flight(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Issue], true).await;
        sqlx::query("update webhooks set failures = 9 where id = $1")
            .bind(target.id)
            .execute(&pool)
            .await
            .unwrap();
        queued(&pool, &app).await;
        queued(&pool, &app).await;
        let [last, sibling] = claim(&pool, 8).await.unwrap().try_into().unwrap();
        sqlx::query("update webhook_deliveries set attempts = 6 where id = $1")
            .bind(last.id)
            .execute(&pool)
            .await
            .unwrap();
        let last = Claimed {
            attempts: 6,
            ..last
        };
        record(&pool, &last, &failed("connection refused"))
            .await
            .unwrap();
        record(&pool, &sibling, &failed("connection refused"))
            .await
            .unwrap();
        due_now(&pool).await;
        assert!(claim(&pool, 8).await.unwrap().is_empty());
        let (rows, _) = deliveries(&pool, target.id, 1).await.unwrap();
        assert!(rows.iter().all(|row| row.status == DeliveryStatus::Failed));
        let hook = find(&pool, app.id, target.id).await.unwrap().unwrap();
        assert_eq!(
            hook.disabled_reason.as_deref(),
            Some("disabled after 10 failed deliveries in a row")
        );
    }

    #[sqlx::test]
    async fn an_enqueue_racing_a_deactivation_never_leaves_a_pending_delivery(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Issue], true).await;
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(enqueue(&mut tx, &payload(&app)).await.unwrap(), 1);
        let deactivation = tokio::spawn({
            let (pool, repo_id, id) = (pool.clone(), app.id, target.id);
            async move { update(&pool, repo_id, id, off()).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        tx.commit().await.unwrap();
        deactivation.await.unwrap().unwrap();
        let (rows, _) = deliveries(&pool, target.id, 1).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, DeliveryStatus::Failed);
    }

    #[sqlx::test]
    async fn settle_enqueues_a_pipeline_event_once_when_it_finishes(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(&pool, &app, &[HookEvent::Pipeline], true).await;
        let (pipeline,): (i64,) = sqlx::query_as(
            "insert into pipelines (repo_id, ref, commit_sha, trigger, actor_id)
            values ($1, 'refs/heads/main', repeat('a', 40), 'push', $2) returning id",
        )
        .bind(app.id)
        .bind(alice.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "insert into jobs (pipeline_id, name, image, script, status) values ($1, 'test', 'x', 'true', 'queued')",
        )
        .bind(pipeline)
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        crate::pipelines::settle(&mut conn, pipeline).await.unwrap();
        assert_eq!(deliveries(&pool, target.id, 1).await.unwrap().0, []);
        sqlx::query("update jobs set status = 'succeeded', finished_at = now()")
            .execute(&pool)
            .await
            .unwrap();
        crate::pipelines::settle(&mut conn, pipeline).await.unwrap();
        crate::pipelines::settle(&mut conn, pipeline).await.unwrap();
        let (rows, _) = deliveries(&pool, target.id, 1).await.unwrap();
        assert_eq!(rows.len(), 1);
        let shown = delivery(&pool, target.id, rows[0].id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shown.request.body["pipeline"]["status"], "succeeded");
        assert_eq!(shown.request.body["action"], "completed");
        assert_eq!(shown.request.body["sender"]["username"], "alice");
        assert_eq!(shown.request.body["repository"]["full_name"], "alice/app");
    }

    #[sqlx::test]
    async fn issue_pull_and_comment_events_load_their_subject(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let target = hook(
            &pool,
            &app,
            &[HookEvent::Issue, HookEvent::PullRequest, HookEvent::Comment],
            true,
        )
        .await;
        let (issue_id,): (i64,) = sqlx::query_as(
            "insert into issues (repo_id, number, author_id, title, body) values ($1, 1, $2, 'Bug', repeat('x', 40000)) returning id",
        )
        .bind(app.id)
        .bind(alice.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let (pull_id,): (i64,) = sqlx::query_as(
            "insert into pull_requests (repo_id, number, author_id, title, source_branch, target_branch, head_sha) \
             values ($1, 2, $2, 'Fix', 'fix', 'main', repeat('b', 40)) returning id",
        )
        .bind(app.id)
        .bind(alice.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let (comment,): (i64,) = sqlx::query_as(
            "insert into issue_comments (issue_id, author_id, body) select id, $1, 'me too' from issues returning id",
        )
        .bind(alice.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        issue(&mut conn, issue_id, HookAction::Opened, alice.id)
            .await
            .unwrap();
        pull(&mut conn, pull_id, HookAction::Merged, None)
            .await
            .unwrap();
        self::comment(&mut conn, Thread::Issue, comment, alice.id)
            .await
            .unwrap();
        self::comment(&mut conn, Thread::PullRequest, comment + 1, alice.id)
            .await
            .unwrap();
        issue(&mut conn, issue_id + 1, HookAction::Opened, alice.id)
            .await
            .unwrap();
        update(
            &pool,
            app.id,
            target.id,
            HookPatch {
                events: Some(&[HookEvent::Push]),
                ..HookPatch::default()
            },
        )
        .await
        .unwrap();
        issue(&mut conn, issue_id, HookAction::Closed, alice.id)
            .await
            .unwrap();
        let (rows, _) = deliveries(&pool, target.id, 1).await.unwrap();
        let bodies: Vec<Value> = bodies(&pool, target.id, &rows).await;
        assert_eq!(
            bodies.len(),
            3,
            "missing subjects and unsubscribed events send nothing"
        );
        assert_eq!(bodies[2]["issue"]["body"].as_str().unwrap().len(), 32_768);
        assert_eq!(bodies[2]["issue"]["author"], "alice");
        assert_eq!(bodies[1]["pull_request"]["head_sha"], "b".repeat(40));
        assert_eq!(bodies[1]["sender"], Value::Null);
        assert_eq!(
            bodies[0]["comment"],
            serde_json::json!({ "id": comment, "body": "me too", "author": "alice", "on": "issue", "number": 1 })
        );
    }

    async fn bodies(pool: &PgPool, hook: i64, rows: &[DeliverySummary]) -> Vec<Value> {
        let mut bodies = Vec::new();
        for row in rows {
            bodies.push(
                delivery(pool, hook, row.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .request
                    .body,
            );
        }
        bodies
    }
}
