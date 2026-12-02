use kibotos_core::webhook::Thread;
use kibotos_core::{Event, ReviewState, Side, TaskState};
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;

use crate::pulls::{Reviewer, record};
use crate::repos::Reader;
use crate::{Error, webhooks};

macro_rules! comment_columns {
    () => {
        "c.id, c.parent_id, c.author_id, o.name as author, c.external_author, c.body, c.path, c.line, c.side,
        c.commit_sha, c.created_at,
        case when c.updated_at <> c.created_at then c.updated_at end as edited_at"
    };
}

macro_rules! task_columns {
    () => {
        "t.id, t.comment_id, t.author_id, o.name as author, t.external_author, t.body, t.state,
        rb.name as resolved_by, t.resolved_at"
    };
}

macro_rules! task_from {
    () => {
        " left join owners o on o.id = t.author_id left join owners rb on rb.id = t.resolved_by"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Comment {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub author_id: Option<i64>,
    pub author: Option<String>,
    pub external_author: Option<String>,
    pub body: String,
    pub path: Option<String>,
    pub line: Option<i32>,
    pub side: Option<String>,
    pub commit_sha: Option<String>,
    pub created_at: OffsetDateTime,
    pub edited_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor<'a> {
    pub path: &'a str,
    pub side: Side,
    pub line: u32,
    pub commit_sha: &'a str,
}

impl Comment {
    #[must_use]
    pub fn anchor(&self) -> Option<Anchor<'_>> {
        Some(Anchor {
            path: self.path.as_deref()?,
            side: self.side.as_deref()?.parse().ok()?,
            line: u32::try_from(self.line?).ok()?,
            commit_sha: self.commit_sha.as_deref()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Task {
    pub id: i64,
    pub comment_id: Option<i64>,
    pub author_id: Option<i64>,
    pub author: Option<String>,
    pub external_author: Option<String>,
    pub body: String,
    #[sqlx(try_from = "String")]
    pub state: TaskState,
    pub resolved_by: Option<String>,
    pub resolved_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    Deleted,
    Missing,
    InUse,
}

pub async fn comments(pool: &PgPool, pr_id: i64) -> Result<Vec<Comment>, Error> {
    let comments = sqlx::query_as(concat!(
        "select ",
        comment_columns!(),
        " from pr_comments c left join owners o on o.id = c.author_id
        where c.pr_id = $1
        order by c.created_at, c.id"
    ))
    .bind(pr_id)
    .fetch_all(pool)
    .await?;
    Ok(comments)
}

pub async fn comment(pool: &PgPool, pr_id: i64, id: i64) -> Result<Option<Comment>, Error> {
    let comment = sqlx::query_as(concat!(
        "select ",
        comment_columns!(),
        " from pr_comments c left join owners o on o.id = c.author_id
        where c.pr_id = $1 and c.id = $2"
    ))
    .bind(pr_id)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(comment)
}

pub async fn count_comments(conn: &mut PgConnection, pr_id: i64) -> Result<i64, Error> {
    let (count,) = sqlx::query_as("select count(*) from pr_comments where pr_id = $1")
        .bind(pr_id)
        .fetch_one(conn)
        .await?;
    Ok(count)
}

pub async fn add_comment(
    conn: &mut PgConnection,
    pr_id: i64,
    author_id: i64,
    body: &str,
    parent: Option<i64>,
    anchor: Option<&Anchor<'_>>,
) -> Result<Comment, Error> {
    let comment: Comment = sqlx::query_as(concat!(
        "with c as (
            insert into pr_comments (pr_id, author_id, body, parent_id, path, side, line, commit_sha)
            values ($1, $2, $3, $4, $5, $6, $7, $8)
            returning *
        ), touched as (
            update pull_requests set updated_at = now() where id = $1
        )
        select ",
        comment_columns!(),
        " from c left join owners o on o.id = c.author_id"
    ))
    .bind(pr_id)
    .bind(author_id)
    .bind(body)
    .bind(parent)
    .bind(anchor.map(|anchor| anchor.path))
    .bind(anchor.map(|anchor| anchor.side.as_str()))
    .bind(anchor.map(|anchor| i32::try_from(anchor.line).unwrap_or(i32::MAX)))
    .bind(anchor.map(|anchor| anchor.commit_sha))
    .fetch_one(&mut *conn)
    .await?;
    webhooks::comment(conn, Thread::PullRequest, comment.id, author_id).await?;
    Ok(comment)
}

pub async fn edit_comment(
    conn: &mut PgConnection,
    pr_id: i64,
    id: i64,
    body: &str,
) -> Result<Option<Comment>, Error> {
    let comment = sqlx::query_as(concat!(
        "with c as (
            update pr_comments set
                body = $3,
                updated_at = case when body = $3 then updated_at else now() end
            where pr_id = $1 and id = $2
            returning *
        )
        select ",
        comment_columns!(),
        " from c left join owners o on o.id = c.author_id"
    ))
    .bind(pr_id)
    .bind(id)
    .bind(body)
    .fetch_optional(conn)
    .await?;
    Ok(comment)
}

pub async fn delete_comment(
    conn: &mut PgConnection,
    pr_id: i64,
    id: i64,
) -> Result<Removal, Error> {
    let found: Option<(i64,)> =
        sqlx::query_as("select id from pr_comments where pr_id = $1 and id = $2 for update")
            .bind(pr_id)
            .bind(id)
            .fetch_optional(&mut *conn)
            .await?;
    if found.is_none() {
        return Ok(Removal::Missing);
    }
    let (in_use,): (bool,) = sqlx::query_as(
        "select exists (select 1 from pr_comments where pr_id = $1 and parent_id = $2)
            or exists (select 1 from pr_tasks where pr_id = $1 and comment_id = $2)",
    )
    .bind(pr_id)
    .bind(id)
    .fetch_one(&mut *conn)
    .await?;
    if in_use {
        return Ok(Removal::InUse);
    }
    sqlx::query("delete from pr_comments where pr_id = $1 and id = $2")
        .bind(pr_id)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(Removal::Deleted)
}

pub async fn tasks(pool: &PgPool, pr_id: i64) -> Result<Vec<Task>, Error> {
    let tasks = sqlx::query_as(concat!(
        "select ",
        task_columns!(),
        " from pr_tasks t",
        task_from!(),
        " where t.pr_id = $1 order by t.created_at, t.id"
    ))
    .bind(pr_id)
    .fetch_all(pool)
    .await?;
    Ok(tasks)
}

pub async fn task(conn: &mut PgConnection, pr_id: i64, id: i64) -> Result<Option<Task>, Error> {
    let task = sqlx::query_as(concat!(
        "select ",
        task_columns!(),
        " from pr_tasks t",
        task_from!(),
        " where t.pr_id = $1 and t.id = $2
        for no key update of t"
    ))
    .bind(pr_id)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(task)
}

pub async fn add_task(
    conn: &mut PgConnection,
    pr_id: i64,
    comment_id: i64,
    author_id: i64,
    body: &str,
) -> Result<Task, Error> {
    let task = sqlx::query_as(concat!(
        "with t as (
            insert into pr_tasks (pr_id, comment_id, author_id, body) values ($1, $2, $3, $4)
            returning *
        ), touched as (
            update pull_requests set updated_at = now() where id = $1
        )
        select ",
        task_columns!(),
        " from t",
        task_from!()
    ))
    .bind(pr_id)
    .bind(comment_id)
    .bind(author_id)
    .bind(body)
    .fetch_one(conn)
    .await?;
    Ok(task)
}

pub async fn update_task(
    conn: &mut PgConnection,
    pr_id: i64,
    id: i64,
    actor_id: i64,
    body: Option<&str>,
    state: Option<TaskState>,
) -> Result<Option<Task>, Error> {
    let task = sqlx::query_as(concat!(
        "with t as (
            update pr_tasks set
                body = coalesce($3, body),
                state = coalesce($4, state),
                resolved_by = case
                    when $4 = 'resolved' and state = 'open' then $5
                    when $4 = 'open' then null
                    else resolved_by end,
                resolved_at = case
                    when $4 = 'resolved' and state = 'open' then now()
                    when $4 = 'open' then null
                    else resolved_at end
            where pr_id = $1 and id = $2
            returning *
        )
        select ",
        task_columns!(),
        " from t",
        task_from!()
    ))
    .bind(pr_id)
    .bind(id)
    .bind(body)
    .bind(state.map(TaskState::as_str))
    .bind(actor_id)
    .fetch_optional(conn)
    .await?;
    Ok(task)
}

pub async fn delete_task(conn: &mut PgConnection, pr_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from pr_tasks where pr_id = $1 and id = $2")
        .bind(pr_id)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn review(
    conn: &mut PgConnection,
    repo_id: i64,
    pr_id: i64,
    reviewer: &Reader,
    state: ReviewState,
    commit_sha: &str,
) -> Result<Reviewer, Error> {
    let before: Option<(String,)> = sqlx::query_as(
        "select state from pr_reviews where pr_id = $1 and reviewer_id = $2 for update",
    )
    .bind(pr_id)
    .bind(reviewer.id)
    .fetch_optional(&mut *conn)
    .await?;
    let (state_text, commit_sha, updated_at): (String, Option<String>, OffsetDateTime) =
        sqlx::query_as(
            "insert into pr_reviews (pr_id, reviewer_id, state, commit_sha) values ($1, $2, $3, $4)
            on conflict (pr_id, reviewer_id) do update set
                state = excluded.state, commit_sha = excluded.commit_sha, updated_at = now()
            returning state, commit_sha, updated_at",
        )
        .bind(pr_id)
        .bind(reviewer.id)
        .bind(state.as_str())
        .bind(commit_sha)
        .fetch_one(&mut *conn)
        .await?;
    let before = before.map_or(Ok(ReviewState::Pending), |(text,)| text.parse());
    let event = match (before, state) {
        (Ok(before), after) if before == after => None,
        (_, ReviewState::Approved) => Some(Event::Approved),
        (_, ReviewState::NeedsWork) => Some(Event::NeedsWork),
        (_, ReviewState::Pending) => Some(Event::Unapproved),
    };
    if let Some(event) = event {
        record(&mut *conn, repo_id, pr_id, Some(reviewer.id), &[event]).await?;
    }
    sqlx::query("update pull_requests set updated_at = now() where id = $1")
        .bind(pr_id)
        .execute(conn)
        .await?;
    Ok(Reviewer {
        username: reviewer.username.clone(),
        state: state_text
            .parse()
            .map_err(|err| sqlx::Error::ColumnDecode {
                index: "state".to_owned(),
                source: Box::new(err),
            })?,
        commit_sha,
        updated_at,
    })
}

#[cfg(test)]
mod tests {
    use kibotos_core::Visibility;

    use super::*;
    use crate::pulls::{self, NewPull};
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::{User, fixture};

    const HEAD: &str = "1111111111111111111111111111111111111111";

    async fn setup(pool: &PgPool) -> (User, User, Repo, i64, i64) {
        let alice = fixture(pool, "alice").await;
        let bob = fixture(pool, "bob").await;
        let mut conn = pool.acquire().await.unwrap();
        let repo = repos::insert(
            &mut conn,
            NewRepo {
                owner_id: alice.id,
                name: "kibotos",
                description: "",
                visibility: Visibility::Public,
            },
        )
        .await
        .unwrap();
        let mut ids = Vec::new();
        for source in ["one", "two"] {
            let number = pulls::create(
                &mut conn,
                NewPull {
                    repo_id: repo.id,
                    author_id: alice.id,
                    title: source,
                    body: "",
                    source,
                    target: "main",
                    head_sha: HEAD,
                    draft: false,
                    reviewers: &[],
                },
            )
            .await
            .unwrap();
            ids.push(
                pulls::find(pool, repo.id, number)
                    .await
                    .unwrap()
                    .unwrap()
                    .summary
                    .id,
            );
        }
        (alice, bob, repo, ids[0], ids[1])
    }

    #[sqlx::test]
    async fn comments_carry_anchors_and_stay_inside_their_pull(pool: PgPool) {
        let (alice, bob, _, one, two) = setup(&pool).await;
        let mut conn = pool.acquire().await.unwrap();
        let anchor = Anchor {
            path: "src/main.rs",
            side: Side::New,
            line: 4,
            commit_sha: HEAD,
        };
        let inline = add_comment(&mut conn, one, bob.id, "why?", None, Some(&anchor))
            .await
            .unwrap();
        assert_eq!(inline.anchor(), Some(anchor));
        assert_eq!(inline.author.as_deref(), Some("bob"));
        let reply = add_comment(&mut conn, one, alice.id, "because", Some(inline.id), None)
            .await
            .unwrap();
        assert_eq!((reply.parent_id, reply.anchor()), (Some(inline.id), None));
        let listed: Vec<i64> = comments(&pool, one)
            .await
            .unwrap()
            .iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(listed, [inline.id, reply.id]);
        assert_eq!(comment(&pool, two, inline.id).await.unwrap(), None);
        assert_eq!(count_comments(&mut conn, one).await.unwrap(), 2);

        let same = edit_comment(&mut conn, one, reply.id, "because")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(same.edited_at, None);
        let edited = edit_comment(&mut conn, one, reply.id, "since")
            .await
            .unwrap()
            .unwrap();
        assert!(edited.edited_at.is_some());
        assert_eq!(
            edit_comment(&mut conn, two, reply.id, "x").await.unwrap(),
            None
        );

        let err = add_comment(&mut conn, two, bob.id, "cross", Some(inline.id), None)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("pr_comments_pr_id_parent_id_fkey"),
            "{err}"
        );
    }

    #[sqlx::test]
    async fn comments_with_replies_or_tasks_cannot_be_deleted(pool: PgPool) {
        let (alice, bob, _, one, two) = setup(&pool).await;
        let mut conn = pool.acquire().await.unwrap();
        let top = add_comment(&mut conn, one, bob.id, "top", None, None)
            .await
            .unwrap();
        let reply = add_comment(&mut conn, one, alice.id, "reply", Some(top.id), None)
            .await
            .unwrap();
        let tasked = add_comment(&mut conn, one, bob.id, "tasked", None, None)
            .await
            .unwrap();
        let task = add_task(&mut conn, one, tasked.id, bob.id, "fix it")
            .await
            .unwrap();

        assert_eq!(
            delete_comment(&mut conn, one, top.id).await.unwrap(),
            Removal::InUse
        );
        assert_eq!(
            delete_comment(&mut conn, one, tasked.id).await.unwrap(),
            Removal::InUse
        );
        assert_eq!(
            delete_comment(&mut conn, two, reply.id).await.unwrap(),
            Removal::Missing
        );
        assert_eq!(
            delete_comment(&mut conn, one, reply.id).await.unwrap(),
            Removal::Deleted
        );
        assert_eq!(
            delete_comment(&mut conn, one, top.id).await.unwrap(),
            Removal::Deleted
        );
        assert!(!delete_task(&mut conn, two, task.id).await.unwrap());
        assert!(delete_task(&mut conn, one, task.id).await.unwrap());
        assert_eq!(
            delete_comment(&mut conn, one, tasked.id).await.unwrap(),
            Removal::Deleted
        );
    }

    #[sqlx::test]
    async fn a_reply_committed_while_a_delete_waits_keeps_the_comment(pool: PgPool) {
        let (alice, bob, _, one, _) = setup(&pool).await;
        let mut conn = pool.acquire().await.unwrap();
        let top = add_comment(&mut conn, one, bob.id, "top", None, None)
            .await
            .unwrap();
        let mut replying = pool.begin().await.unwrap();
        add_comment(&mut replying, one, alice.id, "reply", Some(top.id), None)
            .await
            .unwrap();
        let deleting = tokio::spawn({
            let pool = pool.clone();
            async move {
                let mut tx = pool.begin().await.unwrap();
                let removal = delete_comment(&mut tx, one, top.id).await.unwrap();
                tx.commit().await.unwrap();
                removal
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(!deleting.is_finished(), "the delete waits for the reply");
        replying.commit().await.unwrap();
        assert_eq!(deleting.await.unwrap(), Removal::InUse);
        assert_eq!(comments(&pool, one).await.unwrap().len(), 2);
    }

    #[sqlx::test]
    async fn tasks_resolve_and_reopen_with_who_and_when(pool: PgPool) {
        let (alice, bob, _, one, two) = setup(&pool).await;
        let mut conn = pool.acquire().await.unwrap();
        let top = add_comment(&mut conn, one, bob.id, "top", None, None)
            .await
            .unwrap();
        let task = add_task(&mut conn, one, top.id, bob.id, "fix it")
            .await
            .unwrap();
        assert_eq!(
            (
                task.state,
                task.comment_id,
                task.author.as_deref(),
                task.resolved_by.as_deref()
            ),
            (TaskState::Open, Some(top.id), Some("bob"), None)
        );
        let resolved = update_task(
            &mut conn,
            one,
            task.id,
            alice.id,
            None,
            Some(TaskState::Resolved),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (resolved.state, resolved.resolved_by.as_deref()),
            (TaskState::Resolved, Some("alice"))
        );
        assert!(resolved.resolved_at.is_some());
        let again = update_task(
            &mut conn,
            one,
            task.id,
            bob.id,
            Some("fix it now"),
            Some(TaskState::Resolved),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (again.body.as_str(), again.resolved_by.as_deref()),
            ("fix it now", Some("alice"))
        );
        let reopened = update_task(&mut conn, one, task.id, bob.id, None, Some(TaskState::Open))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (reopened.state, reopened.resolved_by, reopened.resolved_at),
            (TaskState::Open, None, None)
        );
        assert_eq!(
            update_task(&mut conn, two, task.id, bob.id, None, None)
                .await
                .unwrap(),
            None
        );
        assert_eq!(task_ids(&pool, one).await, [task.id]);
        assert_eq!(self::task(&mut conn, two, task.id).await.unwrap(), None);
    }

    async fn task_ids(pool: &PgPool, pr_id: i64) -> Vec<i64> {
        tasks(pool, pr_id)
            .await
            .unwrap()
            .iter()
            .map(|task| task.id)
            .collect()
    }

    #[sqlx::test]
    async fn reviews_record_one_event_per_state_change(pool: PgPool) {
        let (_, bob, repo, one, _) = setup(&pool).await;
        let bob = Reader {
            id: bob.id,
            username: bob.username,
        };
        let mut conn = pool.acquire().await.unwrap();
        let mut states = Vec::new();
        for state in [
            ReviewState::Pending,
            ReviewState::Approved,
            ReviewState::Approved,
            ReviewState::NeedsWork,
            ReviewState::Pending,
        ] {
            let reviewer = review(&mut conn, repo.id, one, &bob, state, HEAD)
                .await
                .unwrap();
            assert_eq!(
                (reviewer.username.as_str(), reviewer.commit_sha.as_deref()),
                ("bob", Some(HEAD))
            );
            states.push(reviewer.state);
        }
        assert_eq!(states[4], ReviewState::Pending);
        let events: Vec<Event> = pulls::events(&pool, repo.id, one)
            .await
            .unwrap()
            .into_iter()
            .map(|item| item.event)
            .collect();
        assert_eq!(
            events,
            [Event::Approved, Event::NeedsWork, Event::Unapproved]
        );
        let listed = pulls::find(&pool, repo.id, 1)
            .await
            .unwrap()
            .unwrap()
            .summary
            .reviewers;
        assert_eq!(listed.len(), 1);
    }
}
