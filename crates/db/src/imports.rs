use kibotos_core::import::{ImportStatus, ImportVia, ItemKind, ItemStatus, LinkKind};
use kibotos_core::{Event, PullState, ReviewState, Strategy, TaskState};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::issues::trim;
use crate::repos::{Reader, next_number};
use crate::reviews::Anchor;
use crate::{Error, offset, unique_violation};

pub const JOB_PAGE_SIZE: i64 = 25;
pub const ITEM_PAGE_SIZE: i64 = 100;
pub const STALE_AFTER_SECONDS: i64 = 120;

macro_rules! job_columns {
    () => {
        "j.id, j.base_url as url, j.project_key as project, j.repo_slug as repo, j.via, j.status,
        j.error, o.name as created_by, j.created_at, j.finished_at,
        (select json_build_object('done', count(*) filter (where i.status <> 'pending'), 'total', count(*))
         from import_items i where i.job_id = j.id) as progress"
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ImportProgress {
    pub done: i64,
    pub total: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct ImportJob {
    pub id: i64,
    /// The Bitbucket base URL
    pub url: String,
    /// The Bitbucket project key
    pub project: String,
    /// The one repository slug imported, or null for the whole project
    #[schema(required = true)]
    pub repo: Option<String>,
    #[sqlx(try_from = "String")]
    pub via: ImportVia,
    #[sqlx(try_from = "String")]
    pub status: ImportStatus,
    #[schema(required = true)]
    pub error: Option<String>,
    /// Username of the admin who started it; null from the CLI
    #[schema(required = true)]
    pub created_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub finished_at: Option<OffsetDateTime>,
    #[sqlx(json)]
    pub progress: ImportProgress,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ItemCounts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comments: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviews: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "page", rename_all = "snake_case")]
pub enum ItemTarget {
    Org {
        org: String,
    },
    Repo {
        owner: String,
        repo: String,
    },
    Settings {
        owner: String,
        repo: String,
    },
    Pull {
        owner: String,
        repo: String,
        number: i64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct ImportItem {
    #[sqlx(try_from = "String")]
    pub kind: ItemKind,
    /// `PRJ`, `PRJ/app`, `PRJ/app#12`, or `PRJ/app#*` when listing the repository's pull requests failed
    pub key: String,
    #[sqlx(try_from = "String")]
    pub status: ItemStatus,
    #[schema(required = true)]
    pub reason: Option<String>,
    #[sqlx(json)]
    pub counts: ItemCounts,
    #[sqlx(json(nullable))]
    #[schema(required = true)]
    pub target: Option<ItemTarget>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct StatusCounts {
    pub pending: i64,
    pub imported: i64,
    pub updated: i64,
    pub unchanged: i64,
    pub skipped: i64,
    pub failed: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct NewJob<'a> {
    pub base_url: &'a str,
    pub project: &'a str,
    pub repo: Option<&'a str>,
    pub via: ImportVia,
    pub created_by: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct Record<'a> {
    pub kind: ItemKind,
    pub key: &'a str,
    pub status: ItemStatus,
    pub reason: Option<&'a str>,
    pub counts: ItemCounts,
    pub target: Option<&'a ItemTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Link {
    pub local_id: i64,
    pub fingerprint: Vec<u8>,
    pub synced_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy)]
pub struct NewLink<'a> {
    pub base_url: &'a str,
    pub kind: LinkKind,
    pub external_id: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    User,
    Org(i64),
}

#[derive(Debug, Clone)]
pub struct ImportedPull<'a> {
    pub repo_id: i64,
    pub author_id: Option<i64>,
    pub external_author: Option<&'a str>,
    pub title: &'a str,
    pub body: &'a str,
    pub source: &'a str,
    pub target: &'a str,
    pub head_sha: &'a str,
    pub state: PullState,
    pub draft: bool,
    pub merge: Option<(Strategy, &'a str)>,
    pub merged_by: Option<i64>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub closed_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct PullRow {
    pub id: i64,
    pub number: i64,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct ImportedComment<'a> {
    pub pr_id: i64,
    pub parent_id: Option<i64>,
    pub author_id: Option<i64>,
    pub external_author: Option<&'a str>,
    pub body: &'a str,
    pub anchor: Option<Anchor<'a>>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct ImportedTask<'a> {
    pub pr_id: i64,
    pub comment_id: Option<i64>,
    pub author_id: Option<i64>,
    pub external_author: Option<&'a str>,
    pub body: &'a str,
    pub state: TaskState,
    pub resolved_by: Option<i64>,
    pub created_at: OffsetDateTime,
    pub resolved_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone)]
pub struct ImportedReview<'a> {
    pub reviewer_id: i64,
    pub state: ReviewState,
    pub commit_sha: Option<&'a str>,
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub struct ImportedEvent<'a> {
    pub repo_id: i64,
    pub pr_id: i64,
    pub actor_id: Option<i64>,
    pub external_actor: Option<&'a str>,
    pub event: &'a Event,
    pub created_at: OffsetDateTime,
}

pub async fn create(pool: &PgPool, job: NewJob<'_>) -> Result<ImportJob, Error> {
    sqlx::query_as(concat!(
        "with j as (
            insert into import_jobs (base_url, project_key, repo_slug, via, created_by)
            values ($1, $2, $3, $4, $5)
            returning *
        )
        select ",
        job_columns!(),
        " from j left join owners o on o.id = j.created_by"
    ))
    .bind(job.base_url)
    .bind(job.project)
    .bind(job.repo)
    .bind(job.via.as_str())
    .bind(job.created_by)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "import_jobs_running_key").then_some(Error::ImportRunning)
        })
    })
}

pub async fn list(pool: &PgPool, page: i64) -> Result<(Vec<ImportJob>, bool), Error> {
    let mut jobs: Vec<ImportJob> = sqlx::query_as(concat!(
        "select ",
        job_columns!(),
        " from import_jobs j left join owners o on o.id = j.created_by
        order by j.id desc
        limit $1 offset $2"
    ))
    .bind(JOB_PAGE_SIZE + 1)
    .bind(offset(page, JOB_PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    let more = trim(&mut jobs, JOB_PAGE_SIZE);
    Ok((jobs, more))
}

pub async fn find(pool: &PgPool, id: i64) -> Result<Option<ImportJob>, Error> {
    let job = sqlx::query_as(concat!(
        "select ",
        job_columns!(),
        " from import_jobs j left join owners o on o.id = j.created_by where j.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(job)
}

pub async fn items(
    pool: &PgPool,
    job_id: i64,
    status: Option<ItemStatus>,
    page: i64,
) -> Result<(Vec<ImportItem>, bool), Error> {
    let mut items: Vec<ImportItem> = sqlx::query_as(
        "select kind, external_key as key, status, reason, counts, target, updated_at
        from import_items
        where job_id = $1 and ($2::text is null or status = $2)
        order by id
        limit $3 offset $4",
    )
    .bind(job_id)
    .bind(status.map(ItemStatus::as_str))
    .bind(ITEM_PAGE_SIZE + 1)
    .bind(offset(page, ITEM_PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    let more = trim(&mut items, ITEM_PAGE_SIZE);
    Ok((items, more))
}

pub async fn tally(pool: &PgPool, job_id: i64) -> Result<StatusCounts, Error> {
    let counts = sqlx::query_as(
        "select count(*) filter (where status = 'pending') as pending,
            count(*) filter (where status = 'imported') as imported,
            count(*) filter (where status = 'updated') as updated,
            count(*) filter (where status = 'unchanged') as unchanged,
            count(*) filter (where status = 'skipped') as skipped,
            count(*) filter (where status = 'failed') as failed
        from import_items where job_id = $1",
    )
    .bind(job_id)
    .fetch_one(pool)
    .await?;
    Ok(counts)
}

pub async fn cancel(pool: &PgPool, id: i64) -> Result<Option<ImportJob>, Error> {
    let requested: Option<(i64,)> = sqlx::query_as(
        "update import_jobs set cancel_requested = true
        where id = $1 and status = 'running'
        returning id",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let job = find(pool, id).await?;
    match (requested, job) {
        (None, Some(_)) => Err(Error::NotRunning),
        (_, job) => Ok(job),
    }
}

pub async fn beat(pool: &PgPool, id: i64) -> Result<bool, Error> {
    let found: Option<(bool,)> = sqlx::query_as(
        "update import_jobs set heartbeat_at = now()
        where id = $1 and status = 'running'
        returning cancel_requested",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some_and(|(cancel,)| !cancel))
}

pub async fn finish(
    pool: &PgPool,
    id: i64,
    status: ImportStatus,
    error: Option<&str>,
) -> Result<(), Error> {
    sqlx::query(
        "update import_jobs set status = $2, error = $3, finished_at = now()
        where id = $1 and status = 'running'",
    )
    .bind(id)
    .bind(status.as_str())
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn reap(pool: &PgPool) -> Result<u64, Error> {
    let done = sqlx::query(
        "update import_jobs set status = 'interrupted', finished_at = now()
        where status = 'running' and heartbeat_at < now() - make_interval(secs => $1)",
    )
    .bind(STALE_AFTER_SECONDS)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

pub async fn pending(
    pool: &PgPool,
    job_id: i64,
    kind: ItemKind,
    keys: &[String],
) -> Result<(), Error> {
    sqlx::query(
        "insert into import_items (job_id, kind, external_key)
        select $1, $2, unnest($3::text[])
        on conflict (job_id, kind, external_key) do nothing",
    )
    .bind(job_id)
    .bind(kind.as_str())
    .bind(keys)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record(pool: &PgPool, job_id: i64, record: Record<'_>) -> Result<(), Error> {
    sqlx::query(
        "insert into import_items (job_id, kind, external_key, status, reason, counts, target)
        values ($1, $2, $3, $4, $5, $6, $7)
        on conflict (job_id, kind, external_key) do update set
            status = excluded.status, reason = excluded.reason, counts = excluded.counts,
            target = excluded.target, updated_at = now()",
    )
    .bind(job_id)
    .bind(record.kind.as_str())
    .bind(record.key)
    .bind(record.status.as_str())
    .bind(record.reason)
    .bind(Json(record.counts))
    .bind(record.target.map(Json))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn failed_items(pool: &PgPool, job_id: i64) -> Result<i64, Error> {
    let (count,) =
        sqlx::query_as("select count(*) from import_items where job_id = $1 and status = 'failed'")
            .bind(job_id)
            .fetch_one(pool)
            .await?;
    Ok(count)
}

pub async fn link(conn: &mut PgConnection, link: NewLink<'_>) -> Result<Option<Link>, Error> {
    let found = sqlx::query_as(
        "select local_id, fingerprint, synced_at from import_links
        where base_url = $1 and kind = $2 and external_id = $3",
    )
    .bind(link.base_url)
    .bind(link.kind.as_str())
    .bind(link.external_id)
    .fetch_optional(conn)
    .await?;
    Ok(found)
}

pub async fn set_link(
    conn: &mut PgConnection,
    link: NewLink<'_>,
    local_id: i64,
    fingerprint: &[u8],
) -> Result<(), Error> {
    sqlx::query(
        "insert into import_links (base_url, kind, external_id, local_id, fingerprint)
        values ($1, $2, $3, $4, $5)
        on conflict (base_url, kind, external_id) do update set
            local_id = excluded.local_id, fingerprint = excluded.fingerprint, synced_at = now()",
    )
    .bind(link.base_url)
    .bind(link.kind.as_str())
    .bind(link.external_id)
    .bind(local_id)
    .bind(fingerprint)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn match_user(conn: &mut PgConnection, slug: &str) -> Result<Option<Reader>, Error> {
    let found = sqlx::query_as(
        "select u.id, o.name as username from users u join owners o on o.id = u.id
        where o.name = lower($1)",
    )
    .bind(slug)
    .fetch_optional(conn)
    .await?;
    Ok(found)
}

pub async fn owner(conn: &mut PgConnection, name: &str) -> Result<Option<Owner>, Error> {
    let found: Option<(i64, String)> =
        sqlx::query_as("select id, kind from owners where name = $1")
            .bind(name)
            .fetch_optional(conn)
            .await?;
    Ok(found.map(|(id, kind)| {
        if kind == "org" {
            Owner::Org(id)
        } else {
            Owner::User
        }
    }))
}

pub async fn org_exists(conn: &mut PgConnection, id: i64) -> Result<bool, Error> {
    let (found,) = sqlx::query_as("select exists (select 1 from orgs where id = $1)")
        .bind(id)
        .fetch_one(conn)
        .await?;
    Ok(found)
}

pub async fn insert_org(
    conn: &mut PgConnection,
    name: &str,
    display_name: &str,
    description: &str,
    owner: Option<i64>,
) -> Result<i64, Error> {
    let (id,): (i64,) = sqlx::query_as(
        "with o as (
            insert into owners (kind, name) values ('org', $1) returning id
        )
        insert into orgs (id, display_name, description)
        select id, $2, $3 from o
        returning id",
    )
    .bind(name)
    .bind(display_name)
    .bind(description)
    .fetch_one(&mut *conn)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "owners_name_key").then_some(Error::NameTaken)
        })
    })?;
    sqlx::query(
        "insert into org_members (org_id, user_id, role) select $1, $2, 'owner' where $2 is not null",
    )
    .bind(id)
    .bind(owner)
    .execute(conn)
    .await?;
    Ok(id)
}

pub async fn update_org(
    conn: &mut PgConnection,
    id: i64,
    display_name: &str,
    description: &str,
) -> Result<(), Error> {
    sqlx::query("update orgs set display_name = $2, description = $3 where id = $1")
        .bind(id)
        .bind(display_name)
        .bind(description)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn set_merge_checks(
    conn: &mut PgConnection,
    repo_id: i64,
    required_approvals: u8,
    resolved_tasks: bool,
) -> Result<bool, Error> {
    let changed: Option<(i64,)> = sqlx::query_as(
        "update repos set required_approvals = $2, require_resolved_tasks = $3, updated_at = now()
        where id = $1
            and (required_approvals, require_resolved_tasks) is distinct from ($2, $3)
        returning id",
    )
    .bind(repo_id)
    .bind(i32::from(required_approvals))
    .bind(resolved_tasks)
    .fetch_optional(conn)
    .await?;
    Ok(changed.is_some())
}

pub async fn set_default_branch(
    conn: &mut PgConnection,
    repo_id: i64,
    branch: &str,
) -> Result<(), Error> {
    sqlx::query("update repos set default_branch = $2 where id = $1 and default_branch <> $2")
        .bind(repo_id)
        .bind(branch)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn lock_pull(conn: &mut PgConnection, id: i64) -> Result<Option<PullRow>, Error> {
    let row = sqlx::query_as(
        "select id, number, updated_at from pull_requests where id = $1 for no key update",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(row)
}

fn pull_exists(err: sqlx::Error) -> Error {
    unique_violation(err, |constraint| {
        (constraint == "pull_requests_open_branches_key").then_some(Error::PullExists)
    })
}

pub async fn insert_pull(
    conn: &mut PgConnection,
    wanted: i64,
    pull: &ImportedPull<'_>,
) -> Result<PullRow, Error> {
    sqlx::query("select id from repos where id = $1 for update")
        .bind(pull.repo_id)
        .execute(&mut *conn)
        .await?;
    let (free,): (bool,) = sqlx::query_as(
        "select $2 > 0
            and not exists (select 1 from pull_requests where repo_id = $1 and number = $2)
            and not exists (select 1 from issues where repo_id = $1 and number = $2)",
    )
    .bind(pull.repo_id)
    .bind(wanted)
    .fetch_one(&mut *conn)
    .await?;
    let number = if free {
        sqlx::query("update repos set next_number = greatest(next_number, $2 + 1) where id = $1")
            .bind(pull.repo_id)
            .bind(wanted)
            .execute(&mut *conn)
            .await?;
        wanted
    } else {
        next_number(&mut *conn, pull.repo_id).await?
    };
    let (strategy, merge_sha) = pull.merge.unzip();
    sqlx::query_as(
        "insert into pull_requests
            (repo_id, number, author_id, external_author, title, body, source_branch, target_branch,
             head_sha, state, draft, merge_strategy, merge_sha, merged_by, created_at, updated_at,
             merged_at, closed_at)
        values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16,
            case when $10 = 'merged' then $17 end, $17)
        returning id, number, updated_at",
    )
    .bind(pull.repo_id)
    .bind(number)
    .bind(pull.author_id)
    .bind(pull.external_author)
    .bind(pull.title)
    .bind(pull.body)
    .bind(pull.source)
    .bind(pull.target)
    .bind(pull.head_sha)
    .bind(pull.state.as_str())
    .bind(pull.draft)
    .bind(strategy.map(Strategy::as_str))
    .bind(merge_sha)
    .bind(pull.merged_by)
    .bind(pull.created_at)
    .bind(pull.updated_at)
    .bind(pull.closed_at)
    .fetch_one(conn)
    .await
    .map_err(pull_exists)
}

pub async fn update_pull(
    conn: &mut PgConnection,
    id: i64,
    pull: &ImportedPull<'_>,
) -> Result<(), Error> {
    let (strategy, merge_sha) = pull.merge.unzip();
    sqlx::query(
        "update pull_requests set
            author_id = $2, external_author = $3, title = $4, body = $5, source_branch = $6,
            target_branch = $7, head_sha = $8, state = $9, draft = $10, merge_strategy = $11,
            merge_sha = $12, merged_by = $13, created_at = $14, updated_at = $15,
            merged_at = case when $9 = 'merged' then $16 end, closed_at = $16,
            base_sha = case when head_sha = $8 and target_branch = $7 then base_sha end,
            merge_base_sha = case when head_sha = $8 and target_branch = $7 then merge_base_sha end,
            mergeability = case when head_sha = $8 and target_branch = $7 then mergeability end,
            conflicts = case when head_sha = $8 and target_branch = $7 then conflicts else '{}' end
        where id = $1",
    )
    .bind(id)
    .bind(pull.author_id)
    .bind(pull.external_author)
    .bind(pull.title)
    .bind(pull.body)
    .bind(pull.source)
    .bind(pull.target)
    .bind(pull.head_sha)
    .bind(pull.state.as_str())
    .bind(pull.draft)
    .bind(strategy.map(Strategy::as_str))
    .bind(merge_sha)
    .bind(pull.merged_by)
    .bind(pull.created_at)
    .bind(pull.updated_at)
    .bind(pull.closed_at)
    .execute(conn)
    .await
    .map_err(pull_exists)?;
    Ok(())
}

pub async fn comment_edited_since(
    conn: &mut PgConnection,
    pr_id: i64,
    id: i64,
    since: OffsetDateTime,
) -> Result<Option<bool>, Error> {
    let found: Option<(bool,)> =
        sqlx::query_as("select updated_at > $3 from pr_comments where pr_id = $1 and id = $2")
            .bind(pr_id)
            .bind(id)
            .bind(since)
            .fetch_optional(conn)
            .await?;
    Ok(found.map(|(edited,)| edited))
}

pub async fn insert_comment(
    conn: &mut PgConnection,
    comment: &ImportedComment<'_>,
) -> Result<i64, Error> {
    let anchor = comment.anchor.as_ref();
    let (id,) = sqlx::query_as(
        "insert into pr_comments
            (pr_id, parent_id, author_id, external_author, body, path, side, line, commit_sha,
             created_at, updated_at)
        values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        returning id",
    )
    .bind(comment.pr_id)
    .bind(comment.parent_id)
    .bind(comment.author_id)
    .bind(comment.external_author)
    .bind(comment.body)
    .bind(anchor.map(|anchor| anchor.path))
    .bind(anchor.map(|anchor| anchor.side.as_str()))
    .bind(anchor.map(|anchor| i32::try_from(anchor.line).unwrap_or(i32::MAX)))
    .bind(anchor.map(|anchor| anchor.commit_sha))
    .bind(comment.created_at)
    .bind(comment.updated_at)
    .fetch_one(conn)
    .await?;
    Ok(id)
}

pub async fn update_comment(
    conn: &mut PgConnection,
    id: i64,
    comment: &ImportedComment<'_>,
) -> Result<(), Error> {
    sqlx::query(
        "update pr_comments set
            author_id = $3, external_author = $4, body = $5, created_at = $6, updated_at = $7
        where pr_id = $1 and id = $2",
    )
    .bind(comment.pr_id)
    .bind(id)
    .bind(comment.author_id)
    .bind(comment.external_author)
    .bind(comment.body)
    .bind(comment.created_at)
    .bind(comment.updated_at)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn task_exists(conn: &mut PgConnection, pr_id: i64, id: i64) -> Result<bool, Error> {
    let (found,) =
        sqlx::query_as("select exists (select 1 from pr_tasks where pr_id = $1 and id = $2)")
            .bind(pr_id)
            .bind(id)
            .fetch_one(conn)
            .await?;
    Ok(found)
}

pub async fn insert_task(conn: &mut PgConnection, task: &ImportedTask<'_>) -> Result<i64, Error> {
    let (id,) = sqlx::query_as(
        "insert into pr_tasks
            (pr_id, comment_id, author_id, external_author, body, state, resolved_by, created_at,
             resolved_at)
        values ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        returning id",
    )
    .bind(task.pr_id)
    .bind(task.comment_id)
    .bind(task.author_id)
    .bind(task.external_author)
    .bind(task.body)
    .bind(task.state.as_str())
    .bind(task.resolved_by)
    .bind(task.created_at)
    .bind(task.resolved_at)
    .fetch_one(conn)
    .await?;
    Ok(id)
}

pub async fn update_task(
    conn: &mut PgConnection,
    id: i64,
    task: &ImportedTask<'_>,
) -> Result<(), Error> {
    sqlx::query(
        "update pr_tasks set
            author_id = $3, external_author = $4, body = $5, state = $6, resolved_by = $7,
            created_at = $8, resolved_at = $9
        where pr_id = $1 and id = $2",
    )
    .bind(task.pr_id)
    .bind(id)
    .bind(task.author_id)
    .bind(task.external_author)
    .bind(task.body)
    .bind(task.state.as_str())
    .bind(task.resolved_by)
    .bind(task.created_at)
    .bind(task.resolved_at)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn event_exists(conn: &mut PgConnection, pr_id: i64, id: i64) -> Result<bool, Error> {
    let (found,) =
        sqlx::query_as("select exists (select 1 from pr_events where pr_id = $1 and id = $2)")
            .bind(pr_id)
            .bind(id)
            .fetch_one(conn)
            .await?;
    Ok(found)
}

pub async fn insert_event(
    conn: &mut PgConnection,
    event: &ImportedEvent<'_>,
) -> Result<i64, Error> {
    let (id,) = sqlx::query_as(
        "insert into pr_events (repo_id, pr_id, actor_id, external_actor, event, created_at)
        values ($1, $2, $3, $4, $5, $6)
        returning id",
    )
    .bind(event.repo_id)
    .bind(event.pr_id)
    .bind(event.actor_id)
    .bind(event.external_actor)
    .bind(Json(event.event))
    .bind(event.created_at)
    .fetch_one(conn)
    .await?;
    Ok(id)
}

pub async fn set_reviews(
    conn: &mut PgConnection,
    pr_id: i64,
    reviews: &[ImportedReview<'_>],
) -> Result<(), Error> {
    sqlx::query("delete from pr_reviews where pr_id = $1")
        .bind(pr_id)
        .execute(&mut *conn)
        .await?;
    for review in reviews {
        sqlx::query(
            "insert into pr_reviews (pr_id, reviewer_id, state, commit_sha, created_at, updated_at)
            values ($1, $2, $3, $4, $5, $5)
            on conflict (pr_id, reviewer_id) do nothing",
        )
        .bind(pr_id)
        .bind(review.reviewer_id)
        .bind(review.state.as_str())
        .bind(review.commit_sha)
        .bind(review.updated_at)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kibotos_core::Visibility;

    use super::*;
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::{User, fixture};

    const BASE: &str = "https://git.example.com";
    const HEAD: &str = "1111111111111111111111111111111111111111";

    async fn job(pool: &PgPool, project: &str, by: Option<&User>) -> Result<ImportJob, Error> {
        create(
            pool,
            NewJob {
                base_url: BASE,
                project,
                repo: None,
                via: ImportVia::Api,
                created_by: by.map(|user| user.id),
            },
        )
        .await
    }

    async fn repo(pool: &PgPool, owner: &User) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name: "app",
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap()
    }

    fn pull<'a>(repo: &Repo, source: &'a str, state: PullState) -> ImportedPull<'a> {
        let at = OffsetDateTime::from_unix_timestamp(1_700_000_100).unwrap();
        ImportedPull {
            repo_id: repo.id,
            author_id: None,
            external_author: Some("Jane Citizen"),
            title: "t",
            body: "",
            source,
            target: "main",
            head_sha: HEAD,
            state,
            draft: false,
            merge: (state == PullState::Merged).then_some((Strategy::Merge, HEAD)),
            merged_by: None,
            created_at: at,
            updated_at: at,
            closed_at: (state != PullState::Open).then_some(at),
        }
    }

    #[sqlx::test]
    async fn one_running_job_per_server_and_project(pool: PgPool) {
        let root = fixture(&pool, "root").await;
        let first = job(&pool, "PRJ", Some(&root)).await.unwrap();
        assert_eq!(
            (first.status, first.via, first.created_by.as_deref()),
            (ImportStatus::Running, ImportVia::Api, Some("root"))
        );
        assert_eq!(first.progress, ImportProgress { done: 0, total: 0 });
        let err = job(&pool, "prj", None).await.unwrap_err();
        assert!(matches!(err, Error::ImportRunning), "{err:?}");
        job(&pool, "OTHER", None).await.unwrap();
        finish(&pool, first.id, ImportStatus::Succeeded, None)
            .await
            .unwrap();
        let again = job(&pool, "PRJ", None).await.unwrap();
        let err = finish(&pool, again.id, ImportStatus::Failed, None).await;
        assert!(err.is_err(), "a failed job needs its error");
        let (jobs, more) = list(&pool, 1).await.unwrap();
        assert_eq!(
            jobs.iter()
                .map(|job| job.project.as_str())
                .collect::<Vec<_>>(),
            ["PRJ", "OTHER", "PRJ"]
        );
        assert!(!more);
        assert_eq!(
            find(&pool, first.id).await.unwrap().unwrap().status,
            ImportStatus::Succeeded
        );
        assert_eq!(find(&pool, 0).await.unwrap(), None);
    }

    #[sqlx::test]
    async fn jobs_list_newest_first_in_pages_of_twenty_five(pool: PgPool) {
        for n in 0..=JOB_PAGE_SIZE {
            let created = job(&pool, &format!("P{n}"), None).await.unwrap();
            finish(&pool, created.id, ImportStatus::Canceled, None)
                .await
                .unwrap();
        }
        let (first, more) = list(&pool, 1).await.unwrap();
        assert_eq!(
            (first.len(), more, first[0].project.as_str()),
            (25, true, "P25")
        );
        let (second, more) = list(&pool, 2).await.unwrap();
        assert_eq!((second.len(), more), (1, false));
    }

    #[sqlx::test]
    async fn cancel_heartbeat_and_reap_follow_the_running_state(pool: PgPool) {
        let running = job(&pool, "PRJ", None).await.unwrap();
        assert!(beat(&pool, running.id).await.unwrap());
        assert!(cancel(&pool, running.id).await.unwrap().is_some());
        assert!(
            !beat(&pool, running.id).await.unwrap(),
            "a canceled job stops"
        );
        assert_eq!(cancel(&pool, 0).await.unwrap(), None);
        finish(&pool, running.id, ImportStatus::Canceled, None)
            .await
            .unwrap();
        let err = cancel(&pool, running.id).await.unwrap_err();
        assert!(matches!(err, Error::NotRunning), "{err:?}");
        assert!(!beat(&pool, running.id).await.unwrap());

        let stale = job(&pool, "STALE", None).await.unwrap();
        let fresh = job(&pool, "FRESH", None).await.unwrap();
        sqlx::query(
            "update import_jobs set heartbeat_at = now() - interval '3 minutes' where id = $1",
        )
        .bind(stale.id)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(reap(&pool).await.unwrap(), 1);
        let status = |id| {
            let pool = pool.clone();
            async move { find(&pool, id).await.unwrap().unwrap() }
        };
        let reaped = status(stale.id).await;
        assert_eq!(reaped.status, ImportStatus::Interrupted);
        assert!(reaped.finished_at.is_some());
        assert_eq!(status(fresh.id).await.status, ImportStatus::Running);
    }

    #[sqlx::test]
    async fn items_go_from_pending_to_recorded_and_count_by_status(pool: PgPool) {
        let created = job(&pool, "PRJ", None).await.unwrap();
        let keys = ["PRJ/app#1".to_owned(), "PRJ/app#2".to_owned()];
        pending(&pool, created.id, ItemKind::Pull, &keys)
            .await
            .unwrap();
        pending(&pool, created.id, ItemKind::Pull, &keys)
            .await
            .unwrap();
        let pull = ItemTarget::Pull {
            owner: "prj".to_owned(),
            repo: "app".to_owned(),
            number: 4,
        };
        record(
            &pool,
            created.id,
            Record {
                kind: ItemKind::Pull,
                key: "PRJ/app#1",
                status: ItemStatus::Imported,
                reason: Some("PR 1 imported as #4"),
                counts: ItemCounts {
                    comments: Some(3),
                    ..ItemCounts::default()
                },
                target: Some(&pull),
            },
        )
        .await
        .unwrap();
        let err = record(
            &pool,
            created.id,
            Record {
                kind: ItemKind::Pull,
                key: "PRJ/app#2",
                status: ItemStatus::Failed,
                reason: None,
                counts: ItemCounts::default(),
                target: None,
            },
        )
        .await;
        assert!(err.is_err(), "a failed item needs its reason");
        let tally = tally(&pool, created.id).await.unwrap();
        assert_eq!((tally.pending, tally.imported, tally.failed), (1, 1, 0));
        let (all, more) = items(&pool, created.id, None, 1).await.unwrap();
        assert!(!more);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].counts.comments, Some(3));
        assert_eq!(all[0].target, Some(pull));
        let (done, _) = items(&pool, created.id, Some(ItemStatus::Imported), 1)
            .await
            .unwrap();
        assert_eq!(done.len(), 1);
        assert_eq!(
            find(&pool, created.id).await.unwrap().unwrap().progress,
            ImportProgress { done: 1, total: 2 }
        );
        assert_eq!(failed_items(&pool, created.id).await.unwrap(), 0);
    }

    #[sqlx::test]
    async fn links_are_keyed_by_server_kind_and_id(pool: PgPool) {
        let mut conn = pool.acquire().await.unwrap();
        let key = NewLink {
            base_url: BASE,
            kind: LinkKind::Pull,
            external_id: "101/1",
        };
        assert_eq!(link(&mut conn, key).await.unwrap(), None);
        set_link(&mut conn, key, 7, &[1; 32]).await.unwrap();
        set_link(&mut conn, key, 8, &[2; 32]).await.unwrap();
        let found = link(&mut conn, key).await.unwrap().unwrap();
        assert_eq!((found.local_id, found.fingerprint), (8, vec![2; 32]));
        let other = NewLink {
            kind: LinkKind::Comment,
            ..key
        };
        assert_eq!(link(&mut conn, other).await.unwrap(), None);
        assert!(set_link(&mut conn, key, 9, &[1; 3]).await.is_err());
    }

    #[sqlx::test]
    async fn users_match_by_name_and_never_by_email(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let mut conn = pool.acquire().await.unwrap();
        let id = |found: Option<Reader>| found.map(|reader| reader.id);
        assert_eq!(
            id(match_user(&mut conn, "Alice").await.unwrap()),
            Some(alice.id)
        );
        assert_eq!(
            match_user(&mut conn, "alice@example.com").await.unwrap(),
            None
        );
        assert_eq!(match_user(&mut conn, "jane").await.unwrap(), None);
    }

    #[sqlx::test]
    async fn orgs_are_made_or_found_by_name(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(owner(&mut conn, "alice").await.unwrap(), Some(Owner::User));
        assert_eq!(owner(&mut conn, "prj").await.unwrap(), None);
        let id = insert_org(&mut conn, "prj", "Platform", "d", Some(alice.id))
            .await
            .unwrap();
        let bare = insert_org(&mut conn, "cli", "", "", None).await.unwrap();
        assert_eq!(owner(&mut conn, "prj").await.unwrap(), Some(Owner::Org(id)));
        assert!(org_exists(&mut conn, bare).await.unwrap());
        assert!(!org_exists(&mut conn, alice.id).await.unwrap());
        let err = insert_org(&mut conn, "alice", "", "", None)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::NameTaken), "{err:?}");
        update_org(&mut conn, id, "Platform 2", "e").await.unwrap();
        let members: Vec<(i64, String)> =
            sqlx::query_as("select org_id, role from org_members order by org_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(members, [(id, "owner".to_owned())]);
    }

    #[sqlx::test]
    async fn pulls_keep_their_number_when_free_and_raise_the_counter(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, &alice).await;
        let mut conn = pool.acquire().await.unwrap();
        let first = insert_pull(&mut conn, 7, &pull(&app, "a", PullState::Open))
            .await
            .unwrap();
        assert_eq!(first.number, 7);
        let taken = insert_pull(&mut conn, 7, &pull(&app, "b", PullState::Merged))
            .await
            .unwrap();
        assert_eq!(taken.number, 8, "a taken number takes the next one");
        let low = insert_pull(&mut conn, 2, &pull(&app, "c", PullState::Declined))
            .await
            .unwrap();
        assert_eq!(low.number, 2);
        assert_eq!(next_number(&mut conn, app.id).await.unwrap(), 9);
        let err = insert_pull(&mut conn, 20, &pull(&app, "a", PullState::Open))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::PullExists), "{err:?}");
        let (external, created): (Option<String>, OffsetDateTime) =
            sqlx::query_as("select external_author, created_at from pull_requests where id = $1")
                .bind(first.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(external.as_deref(), Some("Jane Citizen"));
        assert_eq!(
            created,
            OffsetDateTime::from_unix_timestamp(1_700_000_100).unwrap()
        );
        update_pull(&mut conn, first.id, &pull(&app, "a", PullState::Merged))
            .await
            .unwrap();
        let locked = lock_pull(&mut conn, taken.id).await.unwrap().unwrap();
        assert_eq!(locked.number, 8);
    }

    #[sqlx::test]
    async fn threads_tasks_events_and_reviews_are_written_with_their_dates(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, &alice).await;
        let mut conn = pool.acquire().await.unwrap();
        let row = insert_pull(&mut conn, 1, &pull(&app, "a", PullState::Open))
            .await
            .unwrap();
        let at = OffsetDateTime::from_unix_timestamp(1_700_000_400).unwrap();
        let comment = ImportedComment {
            pr_id: row.id,
            parent_id: None,
            author_id: None,
            external_author: Some("Jane Citizen"),
            body: "why?",
            anchor: Some(Anchor {
                path: "README.md",
                side: kibotos_core::Side::Old,
                line: 2,
                commit_sha: HEAD,
            }),
            created_at: at,
            updated_at: at,
        };
        let root = insert_comment(&mut conn, &comment).await.unwrap();
        assert_eq!(
            comment_edited_since(&mut conn, row.id, root, at)
                .await
                .unwrap(),
            Some(false)
        );
        update_comment(
            &mut conn,
            root,
            &ImportedComment {
                body: "why, really?",
                ..comment.clone()
            },
        )
        .await
        .unwrap();
        sqlx::query("update pr_comments set updated_at = now() where id = $1")
            .bind(root)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            comment_edited_since(&mut conn, row.id, root, at)
                .await
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            comment_edited_since(&mut conn, row.id, 0, at)
                .await
                .unwrap(),
            None
        );
        let task = ImportedTask {
            pr_id: row.id,
            comment_id: Some(root),
            author_id: Some(alice.id),
            external_author: None,
            body: "fix",
            state: TaskState::Open,
            resolved_by: None,
            created_at: at,
            resolved_at: None,
        };
        let task_id = insert_task(&mut conn, &task).await.unwrap();
        update_task(
            &mut conn,
            task_id,
            &ImportedTask {
                state: TaskState::Resolved,
                resolved_at: Some(at),
                ..task
            },
        )
        .await
        .unwrap();
        assert!(task_exists(&mut conn, row.id, task_id).await.unwrap());
        let event = insert_event(
            &mut conn,
            &ImportedEvent {
                repo_id: app.id,
                pr_id: row.id,
                actor_id: None,
                external_actor: Some("Jane Citizen"),
                event: &Event::Approved,
                created_at: at,
            },
        )
        .await
        .unwrap();
        assert!(event_exists(&mut conn, row.id, event).await.unwrap());
        let events = crate::pulls::events(&pool, app.id, row.id).await.unwrap();
        assert_eq!(events[0].external_actor.as_deref(), Some("Jane Citizen"));
        assert_eq!(events[0].created_at, at);
        set_reviews(
            &mut conn,
            row.id,
            &[ImportedReview {
                reviewer_id: alice.id,
                state: ReviewState::Approved,
                commit_sha: Some(HEAD),
                updated_at: at,
            }],
        )
        .await
        .unwrap();
        set_reviews(&mut conn, row.id, &[]).await.unwrap();
        let reviews: i64 = sqlx::query_scalar("select count(*) from pr_reviews")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(reviews, 0);
        let comments = crate::reviews::comments(&pool, row.id).await.unwrap();
        assert_eq!(comments[0].external_author.as_deref(), Some("Jane Citizen"));
        assert_eq!(comments[0].body, "why, really?");
        let tasks = crate::reviews::tasks(&pool, row.id).await.unwrap();
        assert_eq!(tasks[0].state, TaskState::Resolved);
    }

    #[sqlx::test]
    async fn merge_checks_and_default_branch_report_a_change_only_once(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, &alice).await;
        let mut conn = pool.acquire().await.unwrap();
        assert!(!set_merge_checks(&mut conn, app.id, 0, false).await.unwrap());
        assert!(set_merge_checks(&mut conn, app.id, 2, true).await.unwrap());
        assert!(!set_merge_checks(&mut conn, app.id, 2, true).await.unwrap());
        set_default_branch(&mut conn, app.id, "develop")
            .await
            .unwrap();
        let branch: String = sqlx::query_scalar("select default_branch from repos where id = $1")
            .bind(app.id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(branch, "develop");
    }
}
