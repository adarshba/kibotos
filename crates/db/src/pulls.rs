use kibotos_core::webhook::HookAction;
use kibotos_core::{Event, Mergeability, PullState, ReviewState, Strategy};
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::issues::EventItem;
use crate::repos::{Reader, next_number};
use crate::webhooks;
use crate::{Error, offset, unique_violation};

pub const PAGE_SIZE: i64 = 50;
pub const PUSH_LIMIT: i64 = 20;

macro_rules! summary_columns {
    () => {
        "p.id, p.author_id, p.number, p.title, p.state, p.draft, au.name as author,
        p.external_author, p.source_branch as source, p.target_branch as target,
        coalesce((
            select json_agg(json_build_object('username', o.name, 'state', r.state,
                'commit_sha', r.commit_sha, 'updated_at', r.updated_at) order by o.name)
            from pr_reviews r join owners o on o.id = r.reviewer_id
            where r.pr_id = p.id
        ), '[]') as reviewers,
        (select json_build_object(
            'open', count(*) filter (where t.state = 'open'),
            'resolved', count(*) filter (where t.state = 'resolved'))
         from pr_tasks t where t.pr_id = p.id) as tasks,
        (select count(*) from pr_comments c where c.pr_id = p.id) as comments,
        p.created_at, p.updated_at"
    };
}

macro_rules! pull_from {
    () => {
        " from pull_requests p left join owners au on au.id = p.author_id"
    };
}

macro_rules! filter {
    () => {
        " where p.repo_id = $1
        and ($2::text is null or au.name = lower($2))
        and ($3::text is null or exists (
            select 1 from pr_reviews r join owners o on o.id = r.reviewer_id
            where r.pr_id = p.id and o.name = lower($3)))"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Reviewer {
    pub username: String,
    pub state: ReviewState,
    #[schema(required = true)]
    pub commit_sha: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TaskCounts {
    pub open: i64,
    pub resolved: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct PullSummary {
    #[serde(skip)]
    pub id: i64,
    #[serde(skip)]
    pub author_id: Option<i64>,
    pub number: i64,
    pub title: String,
    #[sqlx(try_from = "String")]
    pub state: PullState,
    pub draft: bool,
    #[schema(required = true)]
    pub author: Option<String>,
    /// Who wrote it on Bitbucket, when no kibotos user matched
    #[schema(required = true)]
    pub external_author: Option<String>,
    pub source: String,
    pub target: String,
    #[sqlx(json)]
    pub reviewers: Vec<Reviewer>,
    #[sqlx(json)]
    pub tasks: TaskCounts,
    pub comments: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Pull {
    #[sqlx(flatten)]
    pub summary: PullSummary,
    pub body: String,
    pub head_sha: String,
    pub base_sha: Option<String>,
    pub merge_base_sha: Option<String>,
    pub ahead: i32,
    pub mergeability: Option<String>,
    pub conflicts: Vec<String>,
    pub merge_strategy: Option<String>,
    pub merge_sha: Option<String>,
    pub merged_by: Option<String>,
    pub merged_at: Option<OffsetDateTime>,
    pub closed_at: Option<OffsetDateTime>,
    pub voters: Vec<String>,
}

impl Pull {
    #[must_use]
    pub fn mergeability(&self) -> Option<Mergeability> {
        Some(match self.mergeability.as_deref()? {
            "clean" => Mergeability::Clean {
                fast_forward: self.merge_base_sha == self.base_sha,
            },
            "conflicted" => Mergeability::Conflicted {
                paths: self.conflicts.clone(),
            },
            _ => Mergeability::Unrelated,
        })
    }

    #[must_use]
    pub fn strategy(&self) -> Option<Strategy> {
        self.merge_strategy.as_deref()?.parse().ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PullPage {
    pub pulls: Vec<PullSummary>,
    pub more: bool,
    pub open: i64,
    pub merged: i64,
    pub declined: i64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Filter<'a> {
    pub state: Option<PullState>,
    pub author: Option<&'a str>,
    pub reviewer: Option<&'a str>,
}

#[derive(Debug, Clone, Copy)]
pub struct NewPull<'a> {
    pub repo_id: i64,
    pub author_id: i64,
    pub title: &'a str,
    pub body: &'a str,
    pub source: &'a str,
    pub target: &'a str,
    pub head_sha: &'a str,
    pub draft: bool,
    pub reviewers: &'a [i64],
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Current {
    pub id: i64,
    pub number: i64,
    pub author_id: Option<i64>,
    pub title: String,
    pub body: String,
    pub source: String,
    pub target: String,
    #[sqlx(try_from = "String")]
    pub state: PullState,
    pub draft: bool,
    pub head_sha: String,
    pub base_sha: Option<String>,
    pub merge_base_sha: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Change<'a> {
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
    pub target: Option<&'a str>,
    pub draft: Option<bool>,
    pub reviewers: Option<Vec<Reader>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot<'a> {
    pub base_sha: &'a str,
    pub merge_base_sha: Option<&'a str>,
    pub ahead: usize,
    pub mergeability: &'a Mergeability,
}

fn exists(err: sqlx::Error) -> Error {
    unique_violation(err, |constraint| {
        (constraint == "pull_requests_open_branches_key").then_some(Error::PullExists)
    })
}

pub async fn create(conn: &mut PgConnection, pull: NewPull<'_>) -> Result<i64, Error> {
    let number = next_number(&mut *conn, pull.repo_id).await?;
    let (id,): (i64,) = sqlx::query_as(
        "insert into pull_requests
            (repo_id, number, author_id, title, body, source_branch, target_branch, head_sha, draft)
        values ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        returning id",
    )
    .bind(pull.repo_id)
    .bind(number)
    .bind(pull.author_id)
    .bind(pull.title)
    .bind(pull.body)
    .bind(pull.source)
    .bind(pull.target)
    .bind(pull.head_sha)
    .bind(pull.draft)
    .fetch_one(&mut *conn)
    .await
    .map_err(exists)?;
    sqlx::query("insert into pr_reviews (pr_id, reviewer_id) select $1, unnest($2::bigint[])")
        .bind(id)
        .bind(pull.reviewers)
        .execute(&mut *conn)
        .await?;
    webhooks::pull(conn, id, HookAction::Opened, Some(pull.author_id)).await?;
    Ok(number)
}

pub async fn find(pool: &PgPool, repo_id: i64, number: i64) -> Result<Option<Pull>, Error> {
    let pull = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        ", p.body, p.head_sha, p.base_sha, p.merge_base_sha, p.ahead, p.mergeability, p.conflicts,
        p.merge_strategy, p.merge_sha, mb.name as merged_by, p.merged_at, p.closed_at,
        array(
            select o.name from pr_reviews r join owners o on o.id = r.reviewer_id
            where r.pr_id = p.id
                and repo_role(p.repo_id, r.reviewer_id) is not null
            order by o.name
        ) as voters",
        pull_from!(),
        " left join owners mb on mb.id = p.merged_by
        where p.repo_id = $1 and p.number = $2"
    ))
    .bind(repo_id)
    .bind(number)
    .fetch_optional(pool)
    .await?;
    Ok(pull)
}

pub async fn list(
    pool: &PgPool,
    repo_id: i64,
    filter: Filter<'_>,
    page: i64,
) -> Result<PullPage, Error> {
    let mut pulls: Vec<PullSummary> = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        pull_from!(),
        filter!(),
        " and ($4::text is null or p.state = $4)
        order by p.number desc
        limit $5 offset $6"
    ))
    .bind(repo_id)
    .bind(filter.author)
    .bind(filter.reviewer)
    .bind(filter.state.map(PullState::as_str))
    .bind(PAGE_SIZE + 1)
    .bind(offset(page, PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    let (open, merged, declined): (i64, i64, i64) = sqlx::query_as(concat!(
        "select count(*) filter (where p.state = 'open'),
            count(*) filter (where p.state = 'merged'),
            count(*) filter (where p.state = 'declined')",
        pull_from!(),
        filter!()
    ))
    .bind(repo_id)
    .bind(filter.author)
    .bind(filter.reviewer)
    .fetch_one(pool)
    .await?;
    let size = usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
    let more = pulls.len() > size;
    pulls.truncate(size);
    Ok(PullPage {
        pulls,
        more,
        open,
        merged,
        declined,
    })
}

pub async fn lock(
    conn: &mut PgConnection,
    repo_id: i64,
    number: i64,
) -> Result<Option<Current>, Error> {
    let current = sqlx::query_as(
        "select id, number, author_id, title, body, source_branch as source,
            target_branch as target, state, draft, head_sha, base_sha, merge_base_sha
        from pull_requests
        where repo_id = $1 and number = $2
        for no key update",
    )
    .bind(repo_id)
    .bind(number)
    .fetch_optional(conn)
    .await?;
    Ok(current)
}

pub async fn set_head(
    conn: &mut PgConnection,
    repo_id: i64,
    current: &Current,
    actor: Option<i64>,
    head: &str,
    event: &Event,
) -> Result<(), Error> {
    sqlx::query("update pull_requests set head_sha = $2, updated_at = now() where id = $1")
        .bind(current.id)
        .bind(head)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "update pr_reviews set state = 'pending', updated_at = now()
        where pr_id = $1 and state = 'needs_work'",
    )
    .bind(current.id)
    .execute(&mut *conn)
    .await?;
    record(
        &mut *conn,
        repo_id,
        current.id,
        actor,
        std::slice::from_ref(event),
    )
    .await?;
    webhooks::pull(conn, current.id, HookAction::Synchronized, actor).await
}

pub async fn save_snapshot(
    conn: &mut PgConnection,
    id: i64,
    snapshot: Snapshot<'_>,
) -> Result<(), Error> {
    let (status, conflicts) = match snapshot.mergeability {
        Mergeability::Clean { .. } => ("clean", &[][..]),
        Mergeability::Conflicted { paths } => ("conflicted", paths.as_slice()),
        Mergeability::Unrelated => ("unrelated", &[][..]),
    };
    sqlx::query(
        "update pull_requests set
            base_sha = $2, merge_base_sha = $3, ahead = $4, mergeability = $5, conflicts = $6
        where id = $1",
    )
    .bind(id)
    .bind(snapshot.base_sha)
    .bind(snapshot.merge_base_sha)
    .bind(i32::try_from(snapshot.ahead).unwrap_or(i32::MAX))
    .bind(status)
    .bind(conflicts)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn update(
    conn: &mut PgConnection,
    repo_id: i64,
    actor_id: i64,
    current: &Current,
    change: Change<'_>,
) -> Result<(), Error> {
    let mut events = Vec::new();
    let title = change.title.filter(|title| *title != current.title);
    if let Some(to) = title {
        events.push(Event::TitleChanged {
            from: current.title.clone(),
            to: to.to_owned(),
        });
    }
    let target = change.target.filter(|target| *target != current.target);
    if let Some(to) = target {
        events.push(Event::Retargeted {
            from: current.target.clone(),
            to: to.to_owned(),
        });
    }
    let body = change.body.filter(|body| *body != current.body);
    let draft = change.draft.filter(|draft| *draft != current.draft);
    if let Some(reviewers) = change.reviewers {
        rereview(conn, current.id, &reviewers, &mut events).await?;
    }
    if events.is_empty() && body.is_none() && draft.is_none() {
        return Ok(());
    }
    sqlx::query(
        "update pull_requests set
            title = coalesce($2, title),
            body = coalesce($3, body),
            draft = coalesce($4, draft),
            target_branch = coalesce($5, target_branch),
            base_sha = case when $5 is null then base_sha end,
            merge_base_sha = case when $5 is null then merge_base_sha end,
            mergeability = case when $5 is null then mergeability end,
            conflicts = case when $5 is null then conflicts else '{}' end,
            updated_at = now()
        where id = $1",
    )
    .bind(current.id)
    .bind(title)
    .bind(body)
    .bind(draft)
    .bind(target)
    .execute(&mut *conn)
    .await
    .map_err(exists)?;
    record(&mut *conn, repo_id, current.id, Some(actor_id), &events).await?;
    webhooks::pull(conn, current.id, HookAction::Edited, Some(actor_id)).await
}

async fn rereview(
    conn: &mut PgConnection,
    pr_id: i64,
    reviewers: &[Reader],
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    let had: Vec<Reader> = sqlx::query_as(
        "select r.reviewer_id as id, o.name as username from pr_reviews r
        join owners o on o.id = r.reviewer_id
        where r.pr_id = $1 order by o.name",
    )
    .bind(pr_id)
    .fetch_all(&mut *conn)
    .await?;
    let kept = |users: &[Reader], user: &Reader| users.iter().any(|u| u.id == user.id);
    let removed: Vec<&Reader> = had.iter().filter(|old| !kept(reviewers, old)).collect();
    let added: Vec<&Reader> = reviewers.iter().filter(|new| !kept(&had, new)).collect();
    let ids = |users: &[&Reader]| users.iter().map(|user| user.id).collect::<Vec<_>>();
    sqlx::query("delete from pr_reviews where pr_id = $1 and reviewer_id = any($2)")
        .bind(pr_id)
        .bind(ids(&removed))
        .execute(&mut *conn)
        .await?;
    sqlx::query("insert into pr_reviews (pr_id, reviewer_id) select $1, unnest($2::bigint[])")
        .bind(pr_id)
        .bind(ids(&added))
        .execute(&mut *conn)
        .await?;
    events.extend(removed.into_iter().map(|user| Event::ReviewerRemoved {
        user: user.username.clone(),
    }));
    events.extend(added.into_iter().map(|user| Event::ReviewerAdded {
        user: user.username.clone(),
    }));
    Ok(())
}

pub async fn add_reviewers(
    conn: &mut PgConnection,
    repo_id: i64,
    pr_id: i64,
    actor: i64,
    readers: &[Reader],
) -> Result<(), Error> {
    let ids: Vec<i64> = readers.iter().map(|reader| reader.id).collect();
    let added: Vec<(i64,)> = sqlx::query_as(
        "insert into pr_reviews (pr_id, reviewer_id)
        select $1, unnest($2::bigint[])
        on conflict do nothing
        returning reviewer_id",
    )
    .bind(pr_id)
    .bind(&ids)
    .fetch_all(&mut *conn)
    .await?;
    let events: Vec<Event> = readers
        .iter()
        .filter(|reader| added.iter().any(|(id,)| *id == reader.id))
        .map(|reader| Event::ReviewerAdded {
            user: reader.username.clone(),
        })
        .collect();
    record(conn, repo_id, pr_id, Some(actor), &events).await
}

pub async fn decline(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
    actor: Option<i64>,
) -> Result<(), Error> {
    sqlx::query(
        "update pull_requests set state = 'declined', closed_at = now(), updated_at = now()
        where id = $1",
    )
    .bind(id)
    .execute(&mut *conn)
    .await?;
    record(&mut *conn, repo_id, id, actor, &[Event::Declined]).await?;
    webhooks::pull(conn, id, HookAction::Declined, actor).await
}

pub async fn reopen(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
    actor: i64,
) -> Result<(), Error> {
    sqlx::query(
        "update pull_requests set state = 'open', closed_at = null, updated_at = now()
        where id = $1",
    )
    .bind(id)
    .execute(&mut *conn)
    .await
    .map_err(exists)?;
    record(&mut *conn, repo_id, id, Some(actor), &[Event::Reopened]).await?;
    webhooks::pull(conn, id, HookAction::Reopened, Some(actor)).await
}

pub async fn mark_merged(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
    actor: i64,
    strategy: Strategy,
    sha: &str,
) -> Result<(), Error> {
    sqlx::query(
        "update pull_requests set state = 'merged', merge_strategy = $2, merge_sha = $3,
            merged_by = $4, merged_at = now(), closed_at = now(), updated_at = now()
        where id = $1",
    )
    .bind(id)
    .bind(strategy.as_str())
    .bind(sha)
    .bind(actor)
    .execute(&mut *conn)
    .await?;
    let merged = Event::Merged {
        strategy,
        sha: sha.to_owned(),
    };
    record(&mut *conn, repo_id, id, Some(actor), &[merged]).await?;
    webhooks::pull(conn, id, HookAction::Merged, Some(actor)).await
}

pub async fn record(
    conn: &mut PgConnection,
    repo_id: i64,
    pr_id: i64,
    actor_id: Option<i64>,
    events: &[Event],
) -> Result<(), Error> {
    sqlx::query(
        "insert into pr_events (repo_id, pr_id, actor_id, event)
        select $1, $2, $3, e.value
        from jsonb_array_elements($4) with ordinality as e (value, n)
        order by e.n",
    )
    .bind(repo_id)
    .bind(pr_id)
    .bind(actor_id)
    .bind(Json(events))
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn events(pool: &PgPool, repo_id: i64, pr_id: i64) -> Result<Vec<EventItem>, Error> {
    let events = sqlx::query_as(
        "select e.id, o.name as actor, e.external_actor, e.created_at, e.event
        from pr_events e left join owners o on o.id = e.actor_id
        where e.repo_id = $1 and e.pr_id = $2
        order by e.created_at, e.id",
    )
    .bind(repo_id)
    .bind(pr_id)
    .fetch_all(pool)
    .await?;
    Ok(events)
}

pub async fn touched_by_push(
    pool: &PgPool,
    repo_id: i64,
    moved: &[String],
    deleted: &[String],
) -> Result<Vec<i64>, Error> {
    let numbers: Vec<(i64,)> = sqlx::query_as(
        "select number from pull_requests
        where repo_id = $1 and state = 'open'
            and (source_branch = any($2) or source_branch = any($3) or target_branch = any($3))
        order by number desc
        limit $4",
    )
    .bind(repo_id)
    .bind(moved)
    .bind(deleted)
    .bind(PUSH_LIMIT)
    .fetch_all(pool)
    .await?;
    Ok(numbers.into_iter().map(|(number,)| number).collect())
}

pub async fn open_for(
    pool: &PgPool,
    repo_id: i64,
    source: &str,
    target: &str,
) -> Result<Option<i64>, Error> {
    let found: Option<(i64,)> = sqlx::query_as(
        "select number from pull_requests
        where repo_id = $1 and source_branch = $2 and target_branch = $3 and state = 'open'",
    )
    .bind(repo_id)
    .bind(source)
    .bind(target)
    .fetch_optional(pool)
    .await?;
    Ok(found.map(|(number,)| number))
}

pub async fn lock_open_into(
    conn: &mut PgConnection,
    repo_id: i64,
    target: &str,
) -> Result<Vec<Current>, Error> {
    let stacked = sqlx::query_as(
        "select id, number, author_id, title, body, source_branch as source,
            target_branch as target, state, draft, head_sha, base_sha, merge_base_sha
        from pull_requests
        where repo_id = $1 and target_branch = $2 and state = 'open'
        order by id
        for no key update",
    )
    .bind(repo_id)
    .bind(target)
    .fetch_all(conn)
    .await?;
    Ok(stacked)
}

pub async fn other_open_from(
    conn: &mut PgConnection,
    repo_id: i64,
    source: &str,
    except: i64,
) -> Result<bool, Error> {
    let (found,): (bool,) = sqlx::query_as(
        "select exists (select 1 from pull_requests
            where repo_id = $1 and source_branch = $2 and state = 'open' and id <> $3)",
    )
    .bind(repo_id)
    .bind(source)
    .bind(except)
    .fetch_one(conn)
    .await?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use kibotos_core::Visibility;

    use super::*;
    use crate::issues::{self, NewIssue, TimelineItem};
    use crate::repos::{self, NewRepo, Repo};
    use crate::reviews;
    use crate::users::{User, fixture};

    const HEAD: &str = "1111111111111111111111111111111111111111";
    const BASE: &str = "2222222222222222222222222222222222222222";

    async fn repo(pool: &PgPool, owner: &User, name: &str) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name,
                description: "",
                visibility: Visibility::Public,
            },
        )
        .await
        .unwrap()
    }

    fn reader(user: &User) -> Reader {
        Reader {
            id: user.id,
            username: user.username.clone(),
        }
    }

    async fn open(
        pool: &PgPool,
        repo: &Repo,
        author: &User,
        source: &str,
        reviewers: &[i64],
    ) -> Result<i64, Error> {
        let mut conn = pool.acquire().await.unwrap();
        create(
            &mut conn,
            NewPull {
                repo_id: repo.id,
                author_id: author.id,
                title: source,
                body: "",
                source,
                target: "main",
                head_sha: HEAD,
                draft: false,
                reviewers,
            },
        )
        .await
    }

    async fn issue(pool: &PgPool, repo: &Repo, author: &User) -> i64 {
        let mut conn = pool.acquire().await.unwrap();
        issues::create(
            &mut conn,
            NewIssue {
                repo_id: repo.id,
                author_id: author.id,
                title: "issue",
                body: "",
                milestone: None,
                labels: &[],
                assignees: &[],
            },
        )
        .await
        .unwrap()
    }

    async fn pull(pool: &PgPool, repo: &Repo, number: i64) -> Pull {
        find(pool, repo.id, number).await.unwrap().unwrap()
    }

    async fn kinds(pool: &PgPool, repo: &Repo, number: i64) -> Vec<Event> {
        let id = pull(pool, repo, number).await.summary.id;
        events(pool, repo.id, id)
            .await
            .unwrap()
            .into_iter()
            .map(|item| item.event)
            .collect()
    }

    async fn change(
        pool: &PgPool,
        repo: &Repo,
        number: i64,
        actor: &User,
        change: Change<'_>,
    ) -> Result<(), Error> {
        let mut tx = pool.begin().await.unwrap();
        let current = lock(&mut tx, repo.id, number).await.unwrap().unwrap();
        update(&mut tx, repo.id, actor.id, &current, change).await?;
        tx.commit().await.unwrap();
        Ok(())
    }

    #[sqlx::test]
    async fn issues_and_pulls_share_one_number_sequence(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        assert_eq!(issue(&pool, &kibotos, &alice).await, 1);
        assert_eq!(
            open(&pool, &kibotos, &alice, "feature", &[]).await.unwrap(),
            2
        );
        assert_eq!(issue(&pool, &kibotos, &alice).await, 3);
        assert_eq!(
            issues::numbers(&pool, kibotos.id, &[1, 2, 3])
                .await
                .unwrap(),
            [
                (1, "issues".into()),
                (2, "pulls".into()),
                (3, "issues".into())
            ]
        );
    }

    #[sqlx::test]
    async fn one_open_pull_per_source_and_target(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let first = open(&pool, &kibotos, &alice, "feature", &[]).await.unwrap();
        let err = open(&pool, &kibotos, &alice, "feature", &[])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::PullExists), "{err:?}");
        let other = repo(&pool, &alice, "other").await;
        open(&pool, &other, &alice, "feature", &[]).await.unwrap();

        let mut conn = pool.acquire().await.unwrap();
        decline(
            &mut conn,
            kibotos.id,
            pull(&pool, &kibotos, first).await.summary.id,
            Some(alice.id),
        )
        .await
        .unwrap();
        let second = open(&pool, &kibotos, &alice, "feature", &[]).await.unwrap();
        let err = reopen(
            &mut conn,
            kibotos.id,
            pull(&pool, &kibotos, first).await.summary.id,
            alice.id,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::PullExists), "{err:?}");
        assert_eq!(
            open_for(&pool, kibotos.id, "feature", "main")
                .await
                .unwrap(),
            Some(second)
        );
        assert_eq!(
            open_for(&pool, kibotos.id, "feature", "next")
                .await
                .unwrap(),
            None
        );
    }

    #[sqlx::test]
    async fn find_counts_reviewers_tasks_and_comments_and_reads_the_snapshot(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let number = open(&pool, &kibotos, &alice, "feature", &[carol.id, bob.id])
            .await
            .unwrap();
        let fresh = pull(&pool, &kibotos, number).await;
        assert_eq!(fresh.summary.state, PullState::Open);
        assert_eq!(fresh.summary.author.as_deref(), Some("alice"));
        let names: Vec<(&str, ReviewState)> = fresh
            .summary
            .reviewers
            .iter()
            .map(|reviewer| (reviewer.username.as_str(), reviewer.state))
            .collect();
        assert_eq!(
            names,
            [
                ("bob", ReviewState::Pending),
                ("carol", ReviewState::Pending)
            ]
        );
        assert_eq!(
            fresh.summary.tasks,
            TaskCounts {
                open: 0,
                resolved: 0
            }
        );
        assert_eq!(fresh.mergeability(), None);

        let mut conn = pool.acquire().await.unwrap();
        let id = fresh.summary.id;
        let comment = reviews::add_comment(&mut conn, id, bob.id, "hm", None, None)
            .await
            .unwrap();
        reviews::add_task(&mut conn, id, comment.id, bob.id, "fix")
            .await
            .unwrap();
        let done = reviews::add_task(&mut conn, id, comment.id, bob.id, "also")
            .await
            .unwrap();
        reviews::update_task(
            &mut conn,
            id,
            done.id,
            alice.id,
            None,
            Some(kibotos_core::TaskState::Resolved),
        )
        .await
        .unwrap();
        for (mergeability, merge_base, want) in [
            (
                Mergeability::Clean {
                    fast_forward: false,
                },
                Some(HEAD),
                Mergeability::Clean {
                    fast_forward: false,
                },
            ),
            (
                Mergeability::Clean { fast_forward: true },
                Some(BASE),
                Mergeability::Clean { fast_forward: true },
            ),
            (
                Mergeability::Conflicted {
                    paths: vec!["a".into()],
                },
                Some(HEAD),
                Mergeability::Conflicted {
                    paths: vec!["a".into()],
                },
            ),
            (Mergeability::Unrelated, None, Mergeability::Unrelated),
        ] {
            save_snapshot(
                &mut conn,
                id,
                Snapshot {
                    base_sha: BASE,
                    merge_base_sha: merge_base,
                    ahead: 3,
                    mergeability: &mergeability,
                },
            )
            .await
            .unwrap();
            let read = pull(&pool, &kibotos, number).await;
            assert_eq!(read.mergeability(), Some(want));
            assert_eq!(read.ahead, 3);
        }
        let read = pull(&pool, &kibotos, number).await;
        assert_eq!(
            read.summary.tasks,
            TaskCounts {
                open: 1,
                resolved: 1
            }
        );
        assert_eq!(read.summary.comments, 1);
        assert!(read.summary.updated_at > fresh.summary.updated_at);
    }

    #[sqlx::test]
    async fn list_filters_by_author_and_reviewer_and_counts_every_state(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let one = open(&pool, &kibotos, &alice, "one", &[bob.id])
            .await
            .unwrap();
        let two = open(&pool, &kibotos, &bob, "two", &[]).await.unwrap();
        let three = open(&pool, &kibotos, &bob, "three", &[]).await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let id = |number| {
            let pool = pool.clone();
            let kibotos = kibotos.clone();
            async move { pull(&pool, &kibotos, number).await.summary.id }
        };
        decline(&mut conn, kibotos.id, id(two).await, None)
            .await
            .unwrap();
        mark_merged(
            &mut conn,
            kibotos.id,
            id(three).await,
            alice.id,
            Strategy::Squash,
            HEAD,
        )
        .await
        .unwrap();
        let numbers = |page: &PullPage| {
            page.pulls
                .iter()
                .map(|pull| pull.number)
                .collect::<Vec<_>>()
        };
        let list = |filter: Filter<'static>| {
            let pool = pool.clone();
            async move { super::list(&pool, kibotos.id, filter, 1).await.unwrap() }
        };
        let all = list(Filter::default()).await;
        assert_eq!(numbers(&all), [three, two, one]);
        assert_eq!(
            (all.open, all.merged, all.declined, all.more),
            (1, 1, 1, false)
        );
        let merged = list(Filter {
            state: Some(PullState::Merged),
            ..Filter::default()
        })
        .await;
        assert_eq!(numbers(&merged), [three]);
        let bobs = list(Filter {
            author: Some("Bob"),
            ..Filter::default()
        })
        .await;
        assert_eq!(
            (numbers(&bobs), bobs.open, bobs.merged, bobs.declined),
            (vec![three, two], 0, 1, 1)
        );
        let reviewed = list(Filter {
            reviewer: Some("bob"),
            ..Filter::default()
        })
        .await;
        assert_eq!(numbers(&reviewed), [one]);
        let nobody = list(Filter {
            author: Some("nobody"),
            ..Filter::default()
        })
        .await;
        assert_eq!((nobody.pulls.len(), nobody.open), (0, 0));

        let merged = pull(&pool, &kibotos, three).await;
        assert_eq!(merged.strategy(), Some(Strategy::Squash));
        assert_eq!(merged.merge_sha.as_deref(), Some(HEAD));
        assert_eq!(merged.merged_by.as_deref(), Some("alice"));
        assert!(merged.merged_at.is_some() && merged.closed_at.is_some());
        assert_eq!(
            kinds(&pool, &kibotos, three).await,
            [Event::Merged {
                strategy: Strategy::Squash,
                sha: HEAD.into()
            }]
        );
        assert_eq!(kinds(&pool, &kibotos, two).await, [Event::Declined]);
    }

    #[sqlx::test]
    async fn list_pages_by_fifty(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        for n in 0..=PAGE_SIZE {
            open(&pool, &kibotos, &alice, &format!("b{n}"), &[])
                .await
                .unwrap();
        }
        let first = list(&pool, kibotos.id, Filter::default(), 1).await.unwrap();
        let second = list(&pool, kibotos.id, Filter::default(), 2).await.unwrap();
        assert_eq!(
            (first.pulls.len(), first.more, first.pulls[0].number),
            (50, true, 51)
        );
        assert_eq!((second.pulls.len(), second.more), (1, false));
    }

    #[sqlx::test]
    async fn update_writes_one_event_per_change_and_retarget_drops_the_snapshot(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let number = open(&pool, &kibotos, &alice, "feature", &[bob.id])
            .await
            .unwrap();
        let id = pull(&pool, &kibotos, number).await.summary.id;
        let mut conn = pool.acquire().await.unwrap();
        save_snapshot(
            &mut conn,
            id,
            Snapshot {
                base_sha: BASE,
                merge_base_sha: Some(BASE),
                ahead: 1,
                mergeability: &Mergeability::Unrelated,
            },
        )
        .await
        .unwrap();
        let before = pull(&pool, &kibotos, number).await;

        change(
            &pool,
            &kibotos,
            number,
            &alice,
            Change {
                title: Some("feature"),
                body: Some(""),
                target: Some("main"),
                draft: Some(false),
                reviewers: Some(vec![reader(&bob)]),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            pull(&pool, &kibotos, number).await,
            before,
            "a no-op patch writes nothing"
        );

        change(
            &pool,
            &kibotos,
            number,
            &alice,
            Change {
                title: Some("Feature"),
                body: Some("why"),
                target: Some("next"),
                draft: Some(true),
                reviewers: Some(vec![reader(&carol)]),
            },
        )
        .await
        .unwrap();
        let after = pull(&pool, &kibotos, number).await;
        assert_eq!(
            (
                after.summary.title.as_str(),
                after.body.as_str(),
                after.summary.target.as_str(),
                after.summary.draft
            ),
            ("Feature", "why", "next", true)
        );
        assert_eq!(
            (after.base_sha.as_deref(), after.mergeability()),
            (None, None)
        );
        assert_eq!(after.summary.reviewers.len(), 1);
        assert_eq!(after.summary.reviewers[0].username, "carol");
        assert_eq!(
            kinds(&pool, &kibotos, number).await,
            [
                Event::TitleChanged {
                    from: "feature".into(),
                    to: "Feature".into()
                },
                Event::Retargeted {
                    from: "main".into(),
                    to: "next".into()
                },
                Event::ReviewerRemoved { user: "bob".into() },
                Event::ReviewerAdded {
                    user: "carol".into()
                },
            ]
        );

        let other = open(&pool, &kibotos, &alice, "other", &[]).await.unwrap();
        change(
            &pool,
            &kibotos,
            number,
            &alice,
            Change {
                target: Some("main"),
                ..Change::default()
            },
        )
        .await
        .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let current = lock(&mut tx, kibotos.id, other).await.unwrap().unwrap();
        let mut moved = current.clone();
        moved.source = "feature".into();
        sqlx::query("update pull_requests set source_branch = 'feature', target_branch = 'next' where id = $1")
            .bind(current.id)
            .execute(&mut *tx)
            .await
            .unwrap();
        let err = update(
            &mut tx,
            kibotos.id,
            alice.id,
            &Current {
                target: "next".into(),
                ..moved
            },
            Change {
                target: Some("main"),
                ..Change::default()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::PullExists), "{err:?}");
    }

    #[sqlx::test]
    async fn add_reviewers_keeps_existing_ones_and_records_only_new_ones(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let number = open(&pool, &kibotos, &alice, "feature", &[bob.id])
            .await
            .unwrap();
        let id = pull(&pool, &kibotos, number).await.summary.id;
        let mut conn = pool.acquire().await.unwrap();
        reviews::review(
            &mut conn,
            kibotos.id,
            id,
            &reader(&bob),
            ReviewState::Approved,
            HEAD,
        )
        .await
        .unwrap();
        add_reviewers(
            &mut conn,
            kibotos.id,
            id,
            alice.id,
            &[reader(&bob), reader(&carol)],
        )
        .await
        .unwrap();
        add_reviewers(&mut conn, kibotos.id, id, alice.id, &[reader(&carol)])
            .await
            .unwrap();
        add_reviewers(&mut conn, kibotos.id, id, alice.id, &[])
            .await
            .unwrap();
        let states: Vec<(String, ReviewState)> = pull(&pool, &kibotos, number)
            .await
            .summary
            .reviewers
            .into_iter()
            .map(|reviewer| (reviewer.username, reviewer.state))
            .collect();
        assert_eq!(
            states,
            [
                ("bob".to_owned(), ReviewState::Approved),
                ("carol".to_owned(), ReviewState::Pending)
            ]
        );
        assert_eq!(
            kinds(&pool, &kibotos, number).await,
            [
                Event::Approved,
                Event::ReviewerAdded {
                    user: "carol".into()
                }
            ]
        );
    }

    #[sqlx::test]
    async fn references_land_on_issues_and_pulls_once(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let first = issue(&pool, &kibotos, &alice).await;
        let pr = open(&pool, &kibotos, &alice, "feature", &[]).await.unwrap();
        let source = issue(&pool, &kibotos, &alice).await;
        for _ in 0..2 {
            let mut conn = pool.acquire().await.unwrap();
            issues::reference(
                &mut conn,
                kibotos.id,
                alice.id,
                source,
                &[first, pr, source, 99],
            )
            .await
            .unwrap();
            issues::reference(&mut conn, kibotos.id, alice.id, pr, &[pr])
                .await
                .unwrap();
        }
        assert_eq!(
            kinds(&pool, &kibotos, pr).await,
            [Event::Referenced { source }]
        );
        let issue = issues::find(&pool, kibotos.id, first)
            .await
            .unwrap()
            .unwrap();
        let (timeline, _) = issues::timeline(&pool, kibotos.id, issue.summary.id, 1)
            .await
            .unwrap();
        assert!(matches!(
            timeline.as_slice(),
            [TimelineItem::Event(item)] if item.event == Event::Referenced { source }
        ));
    }

    #[sqlx::test]
    async fn pushes_touch_the_newest_open_pulls_of_their_branches(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let feature = open(&pool, &kibotos, &alice, "feature", &[]).await.unwrap();
        let fix = open(&pool, &kibotos, &alice, "fix", &[]).await.unwrap();
        let closed = open(&pool, &kibotos, &alice, "old", &[]).await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        decline(
            &mut conn,
            kibotos.id,
            pull(&pool, &kibotos, closed).await.summary.id,
            None,
        )
        .await
        .unwrap();
        let touched = |moved: &[&str], deleted: &[&str]| {
            let moved: Vec<String> = moved.iter().map(|b| (*b).to_owned()).collect();
            let deleted: Vec<String> = deleted.iter().map(|b| (*b).to_owned()).collect();
            let pool = pool.clone();
            async move {
                touched_by_push(&pool, kibotos.id, &moved, &deleted)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(touched(&["feature", "old"], &[]).await, [feature]);
        assert_eq!(
            touched(&["main"], &[]).await,
            Vec::<i64>::new(),
            "a moved target stores nothing"
        );
        assert_eq!(touched(&[], &["main"]).await, [fix, feature]);
        assert_eq!(touched(&[], &["fix"]).await, [fix]);
        for n in 0..PUSH_LIMIT {
            open(&pool, &kibotos, &alice, &format!("many-{n}"), &[])
                .await
                .unwrap();
        }
        assert_eq!(touched(&[], &["main"]).await.len(), 20);

        assert!(
            !other_open_from(
                &mut conn,
                kibotos.id,
                "feature",
                pull(&pool, &kibotos, feature).await.summary.id
            )
            .await
            .unwrap()
        );
        assert!(
            other_open_from(&mut conn, kibotos.id, "feature", -1)
                .await
                .unwrap()
        );
    }

    #[sqlx::test]
    async fn event_rows_are_checked_by_kind(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let number = open(&pool, &kibotos, &alice, "feature", &[]).await.unwrap();
        let id = pull(&pool, &kibotos, number).await.summary.id;
        for event in [
            r#"{"kind": "closed"}"#,
            r#"{"kind": "referenced"}"#,
            r#"{"kind": "merged", "source": 1}"#,
        ] {
            let err = sqlx::query(
                "insert into pr_events (repo_id, pr_id, event) values ($1, $2, $3::jsonb)",
            )
            .bind(kibotos.id)
            .bind(id)
            .bind(event)
            .execute(&pool)
            .await
            .expect_err(event);
            assert!(
                matches!(
                    err.as_database_error()
                        .map(sqlx::error::DatabaseError::kind),
                    Some(sqlx::error::ErrorKind::CheckViolation)
                ),
                "{event}: {err}"
            );
        }
        let err = sqlx::query("update pull_requests set base_sha = $2 where id = $1")
            .bind(id)
            .bind(BASE)
            .execute(&pool)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|db| db.constraint()),
            Some("pull_requests_snapshot_check")
        );
    }
}
