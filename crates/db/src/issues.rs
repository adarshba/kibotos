use kibotos_core::webhook::{HookAction, Thread};
use kibotos_core::{Event, IssueState};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, PgConnection, PgPool, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::labels::{LabelChip, MilestoneRef};
use crate::repos::{Reader, next_number};
use crate::{Edit, Error, offset, webhooks};

pub const PAGE_SIZE: i64 = 50;
pub const TIMELINE_PAGE_SIZE: i64 = 100;

macro_rules! summary_columns {
    () => {
        "i.id, i.author_id, i.number, i.title, i.state, au.name as author,
        coalesce((
            select json_agg(json_build_object('id', l.id, 'name', l.name, 'color', l.color)
                order by lower(l.name), l.id)
            from issue_labels il join labels l on l.repo_id = il.repo_id and l.id = il.label_id
            where il.repo_id = i.repo_id and il.issue_id = i.id
        ), '[]') as labels,
        array(
            select o.name from issue_assignees a join owners o on o.id = a.user_id
            where a.issue_id = i.id order by o.name
        ) as assignees,
        case when m.id is not null then json_build_object('id', m.id, 'title', m.title) end as milestone,
        (select count(*) from issue_comments c where c.issue_id = i.id) as comments,
        i.created_at, i.updated_at, i.closed_at"
    };
}

macro_rules! issue_from {
    () => {
        " from issues i
        left join owners au on au.id = i.author_id
        left join milestones m on m.repo_id = i.repo_id and m.id = i.milestone_id"
    };
}

macro_rules! filter {
    () => {
        " where i.repo_id = $1
        and ($2::text is null or exists (
            select 1 from issue_labels il join labels l on l.repo_id = il.repo_id and l.id = il.label_id
            where il.repo_id = i.repo_id and il.issue_id = i.id and lower(l.name) = lower($2)))
        and ($3::text is null or exists (
            select 1 from issue_assignees a join owners o on o.id = a.user_id
            where a.issue_id = i.id and o.name = lower($3)))
        and ($4::text is null or au.name = lower($4))
        and ($5::text is null or lower(m.title) = lower($5))
        and ($6::text is null or i.title ilike $6 or i.body ilike $6)"
    };
}

macro_rules! comment_columns {
    () => {
        "c.id, c.author_id, o.name as author, c.body, c.created_at,
        case when c.updated_at <> c.created_at then c.updated_at end as edited_at"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct IssueSummary {
    #[serde(skip)]
    pub id: i64,
    #[serde(skip)]
    pub author_id: Option<i64>,
    pub number: i64,
    pub title: String,
    #[sqlx(try_from = "String")]
    pub state: IssueState,
    #[schema(required = true)]
    pub author: Option<String>,
    #[sqlx(json)]
    pub labels: Vec<LabelChip>,
    pub assignees: Vec<String>,
    #[sqlx(json(nullable))]
    #[schema(required = true)]
    pub milestone: Option<MilestoneRef>,
    pub comments: i64,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub closed_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Issue {
    #[sqlx(flatten)]
    pub summary: IssueSummary,
    pub body: String,
    pub closed_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct IssuePage {
    pub issues: Vec<IssueSummary>,
    pub more: bool,
    pub open: i64,
    pub closed: i64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Filter<'a> {
    pub state: Option<IssueState>,
    pub label: Option<&'a str>,
    pub assignee: Option<&'a str>,
    pub author: Option<&'a str>,
    pub milestone: Option<&'a str>,
    pub q: Option<&'a str>,
}

#[derive(Debug, Clone, Copy)]
pub struct NewIssue<'a> {
    pub repo_id: i64,
    pub author_id: i64,
    pub title: &'a str,
    pub body: &'a str,
    pub milestone: Option<i64>,
    pub labels: &'a [i64],
    pub assignees: &'a [i64],
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Current {
    pub id: i64,
    pub author_id: Option<i64>,
    pub number: i64,
    pub title: String,
    pub body: String,
    #[sqlx(try_from = "String")]
    pub state: IssueState,
    #[sqlx(json(nullable))]
    pub milestone: Option<MilestoneRef>,
}

#[derive(Debug, Clone, Default)]
pub struct Change<'a> {
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
    pub state: Option<IssueState>,
    pub milestone: Edit<MilestoneRef>,
    pub labels: Option<Vec<LabelChip>>,
    pub assignees: Option<Vec<Reader>>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Comment {
    pub id: i64,
    #[serde(skip)]
    pub author_id: Option<i64>,
    #[schema(required = true)]
    pub author: Option<String>,
    pub body: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub edited_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct EventItem {
    pub id: i64,
    #[schema(required = true)]
    pub actor: Option<String>,
    /// Who did it on Bitbucket, when no kibotos user matched
    #[schema(required = true)]
    pub external_actor: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[sqlx(json)]
    pub event: Event,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineItem {
    Comment(Comment),
    Event(EventItem),
}

impl FromRow<'_, PgRow> for TimelineItem {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        match row.try_get::<&str, _>("kind")? {
            "comment" => Comment::from_row(row).map(Self::Comment),
            _ => EventItem::from_row(row).map(Self::Event),
        }
    }
}

pub(crate) fn trim<T>(rows: &mut Vec<T>, size: i64) -> bool {
    let size = usize::try_from(size).unwrap_or(usize::MAX);
    let more = rows.len() > size;
    rows.truncate(size);
    more
}

fn pattern(q: &str) -> String {
    let mut escaped = String::with_capacity(q.len() + 2);
    escaped.push('%');
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped.push('%');
    escaped
}

pub async fn create(conn: &mut PgConnection, issue: NewIssue<'_>) -> Result<i64, Error> {
    let number = next_number(&mut *conn, issue.repo_id).await?;
    let (id,): (i64,) = sqlx::query_as(
        "insert into issues (repo_id, number, author_id, title, body, milestone_id)
        values ($1, $2, $3, $4, $5, $6)
        returning id",
    )
    .bind(issue.repo_id)
    .bind(number)
    .bind(issue.author_id)
    .bind(issue.title)
    .bind(issue.body)
    .bind(issue.milestone)
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query(
        "insert into issue_labels (repo_id, issue_id, label_id)
        select $1, $2, unnest($3::bigint[])",
    )
    .bind(issue.repo_id)
    .bind(id)
    .bind(issue.labels)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "insert into issue_assignees (issue_id, user_id)
        select $1, unnest($2::bigint[])",
    )
    .bind(id)
    .bind(issue.assignees)
    .execute(&mut *conn)
    .await?;
    webhooks::issue(conn, id, HookAction::Opened, issue.author_id).await?;
    Ok(number)
}

pub async fn find(pool: &PgPool, repo_id: i64, number: i64) -> Result<Option<Issue>, Error> {
    let issue = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        ", i.body, cb.name as closed_by",
        issue_from!(),
        " left join owners cb on cb.id = i.closed_by
        where i.repo_id = $1 and i.number = $2"
    ))
    .bind(repo_id)
    .bind(number)
    .fetch_optional(pool)
    .await?;
    Ok(issue)
}

pub async fn list(
    pool: &PgPool,
    repo_id: i64,
    filter: Filter<'_>,
    page: i64,
) -> Result<IssuePage, Error> {
    let q = filter.q.map(pattern);
    let mut issues: Vec<IssueSummary> = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        issue_from!(),
        filter!(),
        " and ($7::text is null or i.state = $7)
        order by i.number desc
        limit $8 offset $9"
    ))
    .bind(repo_id)
    .bind(filter.label)
    .bind(filter.assignee)
    .bind(filter.author)
    .bind(filter.milestone)
    .bind(q.as_deref())
    .bind(filter.state.map(IssueState::as_str))
    .bind(PAGE_SIZE + 1)
    .bind(offset(page, PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    let (open, closed): (i64, i64) = sqlx::query_as(concat!(
        "select count(*) filter (where i.state = 'open'), count(*) filter (where i.state = 'closed')",
        issue_from!(),
        filter!()
    ))
    .bind(repo_id)
    .bind(filter.label)
    .bind(filter.assignee)
    .bind(filter.author)
    .bind(filter.milestone)
    .bind(q.as_deref())
    .fetch_one(pool)
    .await?;
    let more = trim(&mut issues, PAGE_SIZE);
    Ok(IssuePage {
        issues,
        more,
        open,
        closed,
    })
}

pub async fn lock(
    conn: &mut PgConnection,
    repo_id: i64,
    number: i64,
) -> Result<Option<Current>, Error> {
    let current = sqlx::query_as(
        "select i.id, i.author_id, i.number, i.title, i.body, i.state,
            case when m.id is not null then json_build_object('id', m.id, 'title', m.title) end as milestone
        from issues i
        left join milestones m on m.repo_id = i.repo_id and m.id = i.milestone_id
        where i.repo_id = $1 and i.number = $2
        for no key update of i",
    )
    .bind(repo_id)
    .bind(number)
    .fetch_optional(conn)
    .await?;
    Ok(current)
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
    let body = change.body.filter(|body| *body != current.body);
    let state = change.state.filter(|state| *state != current.state);
    match state {
        Some(IssueState::Closed) => events.push(Event::Closed),
        Some(IssueState::Open) => events.push(Event::Reopened),
        None => {}
    }
    let milestone = match change.milestone {
        Edit::Keep => current.milestone.clone(),
        Edit::Clear => None,
        Edit::Set(milestone) => Some(milestone),
    };
    let moved = milestone.as_ref().map(|m| m.id) != current.milestone.as_ref().map(|m| m.id);
    if moved {
        events.push(Event::Milestoned {
            from: current.milestone.as_ref().map(|m| m.title.clone()),
            to: milestone.as_ref().map(|m| m.title.clone()),
        });
    }
    if let Some(labels) = change.labels {
        relabel(conn, repo_id, current.id, &labels, &mut events).await?;
    }
    if let Some(assignees) = change.assignees {
        reassign(conn, current.id, &assignees, &mut events).await?;
    }
    if events.is_empty() && body.is_none() {
        return Ok(());
    }
    sqlx::query(
        "update issues set
            title = coalesce($2, title),
            body = coalesce($3, body),
            state = coalesce($4, state),
            closed_at = case $4 when 'closed' then now() when 'open' then null else closed_at end,
            closed_by = case $4 when 'closed' then $5 when 'open' then null else closed_by end,
            milestone_id = case when $6 then $7 else milestone_id end,
            updated_at = now()
        where id = $1",
    )
    .bind(current.id)
    .bind(title)
    .bind(body)
    .bind(state.map(IssueState::as_str))
    .bind(actor_id)
    .bind(moved)
    .bind(milestone.map(|m| m.id))
    .execute(&mut *conn)
    .await?;
    record(&mut *conn, repo_id, current.id, actor_id, &events).await?;
    let action = match state {
        Some(IssueState::Closed) => HookAction::Closed,
        Some(IssueState::Open) => HookAction::Reopened,
        None => return Ok(()),
    };
    webhooks::issue(conn, current.id, action, actor_id).await
}

async fn relabel(
    conn: &mut PgConnection,
    repo_id: i64,
    issue_id: i64,
    labels: &[LabelChip],
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    let had: Vec<LabelChip> = sqlx::query_as(
        "select l.id, l.name, l.color from issue_labels il
        join labels l on l.repo_id = il.repo_id and l.id = il.label_id
        where il.repo_id = $1 and il.issue_id = $2
        order by lower(l.name), l.id",
    )
    .bind(repo_id)
    .bind(issue_id)
    .fetch_all(&mut *conn)
    .await?;
    let kept = |chips: &[LabelChip], chip: &LabelChip| chips.iter().any(|c| c.id == chip.id);
    let removed: Vec<&LabelChip> = had.iter().filter(|old| !kept(labels, old)).collect();
    let added: Vec<&LabelChip> = labels.iter().filter(|new| !kept(&had, new)).collect();
    let ids = |chips: &[&LabelChip]| chips.iter().map(|chip| chip.id).collect::<Vec<_>>();
    sqlx::query(
        "delete from issue_labels where repo_id = $1 and issue_id = $2 and label_id = any($3)",
    )
    .bind(repo_id)
    .bind(issue_id)
    .bind(ids(&removed))
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "insert into issue_labels (repo_id, issue_id, label_id)
        select $1, $2, unnest($3::bigint[])",
    )
    .bind(repo_id)
    .bind(issue_id)
    .bind(ids(&added))
    .execute(&mut *conn)
    .await?;
    events.extend(removed.into_iter().map(|chip| Event::Unlabelled {
        name: chip.name.clone(),
        color: chip.color.clone(),
    }));
    events.extend(added.into_iter().map(|chip| Event::Labelled {
        name: chip.name.clone(),
        color: chip.color.clone(),
    }));
    Ok(())
}

async fn reassign(
    conn: &mut PgConnection,
    issue_id: i64,
    assignees: &[Reader],
    events: &mut Vec<Event>,
) -> Result<(), Error> {
    let had: Vec<Reader> = sqlx::query_as(
        "select a.user_id as id, o.name as username from issue_assignees a
        join owners o on o.id = a.user_id
        where a.issue_id = $1 order by o.name",
    )
    .bind(issue_id)
    .fetch_all(&mut *conn)
    .await?;
    let kept = |users: &[Reader], user: &Reader| users.iter().any(|u| u.id == user.id);
    let removed: Vec<&Reader> = had.iter().filter(|old| !kept(assignees, old)).collect();
    let added: Vec<&Reader> = assignees.iter().filter(|new| !kept(&had, new)).collect();
    let ids = |users: &[&Reader]| users.iter().map(|user| user.id).collect::<Vec<_>>();
    sqlx::query("delete from issue_assignees where issue_id = $1 and user_id = any($2)")
        .bind(issue_id)
        .bind(ids(&removed))
        .execute(&mut *conn)
        .await?;
    sqlx::query("insert into issue_assignees (issue_id, user_id) select $1, unnest($2::bigint[])")
        .bind(issue_id)
        .bind(ids(&added))
        .execute(&mut *conn)
        .await?;
    events.extend(removed.into_iter().map(|user| Event::Unassigned {
        user: user.username.clone(),
    }));
    events.extend(added.into_iter().map(|user| Event::Assigned {
        user: user.username.clone(),
    }));
    Ok(())
}

async fn record(
    conn: &mut PgConnection,
    repo_id: i64,
    issue_id: i64,
    actor_id: i64,
    events: &[Event],
) -> Result<(), Error> {
    sqlx::query(
        "insert into issue_events (repo_id, issue_id, actor_id, event)
        select $1, $2, $3, e.value
        from jsonb_array_elements($4) with ordinality as e (value, n)
        order by e.n",
    )
    .bind(repo_id)
    .bind(issue_id)
    .bind(actor_id)
    .bind(Json(events))
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn reference(
    conn: &mut PgConnection,
    repo_id: i64,
    actor_id: i64,
    source: i64,
    numbers: &[i64],
) -> Result<(), Error> {
    sqlx::query(
        "with issue_refs as (
            insert into issue_events (repo_id, issue_id, actor_id, event)
            select i.repo_id, i.id, $2, $3
            from issues i
            where i.repo_id = $1 and i.number = any($4) and i.number <> $5
            on conflict (issue_id, source) where kind = 'referenced' do nothing
        )
        insert into pr_events (repo_id, pr_id, actor_id, event)
        select p.repo_id, p.id, $2, $3
        from pull_requests p
        where p.repo_id = $1 and p.number = any($4) and p.number <> $5
        on conflict (pr_id, source) where kind = 'referenced' do nothing",
    )
    .bind(repo_id)
    .bind(actor_id)
    .bind(Json(Event::Referenced { source }))
    .bind(numbers)
    .bind(source)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn numbers(
    pool: &PgPool,
    repo_id: i64,
    numbers: &[i64],
) -> Result<Vec<(i64, String)>, Error> {
    let found = sqlx::query_as(
        "select number, 'issues'::text from issues where repo_id = $1 and number = any($2)
        union all
        select number, 'pulls'::text from pull_requests where repo_id = $1 and number = any($2)
        order by 1",
    )
    .bind(repo_id)
    .bind(numbers)
    .fetch_all(pool)
    .await?;
    Ok(found)
}

pub async fn comment(pool: &PgPool, issue_id: i64, id: i64) -> Result<Option<Comment>, Error> {
    let comment = sqlx::query_as(concat!(
        "select ",
        comment_columns!(),
        " from issue_comments c left join owners o on o.id = c.author_id
        where c.issue_id = $1 and c.id = $2"
    ))
    .bind(issue_id)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(comment)
}

pub async fn add_comment(
    conn: &mut PgConnection,
    issue_id: i64,
    author_id: i64,
    body: &str,
) -> Result<Comment, Error> {
    let comment: Comment = sqlx::query_as(concat!(
        "with c as (
            insert into issue_comments (issue_id, author_id, body) values ($1, $2, $3)
            returning *
        ), touched as (
            update issues set updated_at = now() where id = $1
        )
        select ",
        comment_columns!(),
        " from c left join owners o on o.id = c.author_id"
    ))
    .bind(issue_id)
    .bind(author_id)
    .bind(body)
    .fetch_one(&mut *conn)
    .await?;
    webhooks::comment(conn, Thread::Issue, comment.id, author_id).await?;
    Ok(comment)
}

pub async fn edit_comment(
    conn: &mut PgConnection,
    issue_id: i64,
    id: i64,
    body: &str,
) -> Result<Option<Comment>, Error> {
    let comment = sqlx::query_as(concat!(
        "with c as (
            update issue_comments set
                body = $3,
                updated_at = case when body = $3 then updated_at else now() end
            where issue_id = $1 and id = $2
            returning *
        )
        select ",
        comment_columns!(),
        " from c left join owners o on o.id = c.author_id"
    ))
    .bind(issue_id)
    .bind(id)
    .bind(body)
    .fetch_optional(conn)
    .await?;
    Ok(comment)
}

pub async fn delete_comment(pool: &PgPool, issue_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from issue_comments where issue_id = $1 and id = $2")
        .bind(issue_id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn timeline(
    pool: &PgPool,
    repo_id: i64,
    issue_id: i64,
    page: i64,
) -> Result<(Vec<TimelineItem>, bool), Error> {
    let mut items: Vec<TimelineItem> = sqlx::query_as(
        "select * from (
            select 'comment' as kind, c.id, c.author_id, o.name as author, null::text as actor,
                null::text as external_actor, c.body,
                case when c.updated_at <> c.created_at then c.updated_at end as edited_at,
                null::jsonb as event, c.created_at
            from issue_comments c left join owners o on o.id = c.author_id
            where c.issue_id = $2
            union all
            select 'event', e.id, null, null, o.name, null, null, null, e.event, e.created_at
            from issue_events e left join owners o on o.id = e.actor_id
            where e.repo_id = $1 and e.issue_id = $2
        ) t
        order by created_at, kind, id
        limit $3 offset $4",
    )
    .bind(repo_id)
    .bind(issue_id)
    .bind(TIMELINE_PAGE_SIZE + 1)
    .bind(offset(page, TIMELINE_PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    let more = trim(&mut items, TIMELINE_PAGE_SIZE);
    Ok((items, more))
}

#[cfg(test)]
mod tests {
    use kibotos_core::{Role, Visibility};

    use super::*;
    use crate::labels::{self, NewLabel, NewMilestone};
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::{User, fixture};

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

    async fn open(pool: &PgPool, repo: &Repo, author: &User, title: &str, body: &str) -> i64 {
        let mut conn = pool.acquire().await.unwrap();
        create(
            &mut conn,
            NewIssue {
                repo_id: repo.id,
                author_id: author.id,
                title,
                body,
                milestone: None,
                labels: &[],
                assignees: &[],
            },
        )
        .await
        .unwrap()
    }

    async fn label(pool: &PgPool, repo: &Repo, name: &str) -> LabelChip {
        let label = labels::create(
            pool,
            repo.id,
            NewLabel {
                name,
                color: "#d73a4a",
                description: "",
            },
        )
        .await
        .unwrap();
        LabelChip {
            id: label.id,
            name: label.name,
            color: label.color,
        }
    }

    async fn milestone(pool: &PgPool, repo: &Repo, title: &str) -> MilestoneRef {
        let milestone = labels::create_milestone(
            pool,
            repo.id,
            NewMilestone {
                title,
                description: "",
                due_on: None,
                state: kibotos_core::MilestoneState::Open,
            },
        )
        .await
        .unwrap();
        MilestoneRef {
            id: milestone.id,
            title: milestone.title,
        }
    }

    async fn change(pool: &PgPool, repo: &Repo, number: i64, actor: &User, change: Change<'_>) {
        let mut tx = pool.begin().await.unwrap();
        let current = lock(&mut tx, repo.id, number).await.unwrap().unwrap();
        update(&mut tx, repo.id, actor.id, &current, change)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn events(pool: &PgPool, repo: &Repo, number: i64) -> Vec<Event> {
        let issue = find(pool, repo.id, number).await.unwrap().unwrap();
        timeline(pool, repo.id, issue.summary.id, 1)
            .await
            .unwrap()
            .0
            .into_iter()
            .filter_map(|item| match item {
                TimelineItem::Event(item) => Some(item.event),
                TimelineItem::Comment(_) => None,
            })
            .collect()
    }

    fn numbers_of(page: &IssuePage) -> Vec<i64> {
        page.issues.iter().map(|issue| issue.number).collect()
    }

    fn reader(user: &User) -> Reader {
        Reader {
            id: user.id,
            username: user.username.clone(),
        }
    }

    #[sqlx::test]
    async fn concurrent_creates_get_distinct_consecutive_numbers(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let other = repo(&pool, &alice, "other").await;
        let tasks: Vec<_> = (0..12)
            .map(|n| {
                let pool = pool.clone();
                let (repo, alice) = (kibotos.clone(), alice.clone());
                tokio::spawn(async move {
                    let mut tx = pool.begin().await.unwrap();
                    let number = create(
                        &mut tx,
                        NewIssue {
                            repo_id: repo.id,
                            author_id: alice.id,
                            title: &format!("issue {n}"),
                            body: "",
                            milestone: None,
                            labels: &[],
                            assignees: &[],
                        },
                    )
                    .await
                    .unwrap();
                    tx.commit().await.unwrap();
                    number
                })
            })
            .collect();
        let mut numbers = Vec::new();
        for task in tasks {
            numbers.push(task.await.unwrap());
        }
        numbers.sort_unstable();
        assert_eq!(numbers, (1..=12).collect::<Vec<_>>());
        assert_eq!(open(&pool, &other, &alice, "first", "").await, 1);
    }

    #[sqlx::test]
    async fn a_rolled_back_create_returns_its_number(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let mut tx = pool.begin().await.unwrap();
        let number = create(
            &mut tx,
            NewIssue {
                repo_id: kibotos.id,
                author_id: alice.id,
                title: "gone",
                body: "",
                milestone: None,
                labels: &[],
                assignees: &[],
            },
        )
        .await
        .unwrap();
        assert_eq!(number, 1);
        tx.rollback().await.unwrap();
        assert_eq!(open(&pool, &kibotos, &alice, "kept", "").await, 1);
        assert!(find(&pool, kibotos.id, 2).await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn create_keeps_labels_assignees_and_milestone_without_events(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let carol = fixture(&pool, "carol").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let bug = label(&pool, &kibotos, "bug").await;
        let api = label(&pool, &kibotos, "API").await;
        let v1 = milestone(&pool, &kibotos, "v1").await;
        let mut conn = pool.acquire().await.unwrap();
        let number = create(
            &mut conn,
            NewIssue {
                repo_id: kibotos.id,
                author_id: alice.id,
                title: "Crash on push",
                body: "it **breaks**",
                milestone: Some(v1.id),
                labels: &[bug.id, api.id],
                assignees: &[carol.id, alice.id],
            },
        )
        .await
        .unwrap();
        let issue = find(&pool, kibotos.id, number).await.unwrap().unwrap();
        assert_eq!(issue.summary.title, "Crash on push");
        assert_eq!(issue.body, "it **breaks**");
        assert_eq!(issue.summary.state, IssueState::Open);
        assert_eq!(issue.summary.author.as_deref(), Some("alice"));
        assert_eq!(issue.summary.author_id, Some(alice.id));
        assert_eq!(issue.summary.labels, [api, bug]);
        assert_eq!(issue.summary.assignees, ["alice", "carol"]);
        assert_eq!(issue.summary.milestone, Some(v1));
        assert_eq!(issue.summary.comments, 0);
        assert_eq!(issue.summary.closed_at, None);
        assert_eq!(issue.closed_by, None);
        assert_eq!(events(&pool, &kibotos, number).await, []);
    }

    #[sqlx::test]
    async fn update_writes_changed_fields_and_one_event_each(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let bug = label(&pool, &kibotos, "bug").await;
        let ui = label(&pool, &kibotos, "ui").await;
        let v1 = milestone(&pool, &kibotos, "v1").await;
        let v2 = milestone(&pool, &kibotos, "v2").await;
        let number = open(&pool, &kibotos, &alice, "Crash", "body").await;
        let before = find(&pool, kibotos.id, number).await.unwrap().unwrap();

        change(
            &pool,
            &kibotos,
            number,
            &bob,
            Change {
                title: Some("Crash"),
                body: Some("body"),
                state: Some(IssueState::Open),
                milestone: Edit::Clear,
                labels: Some(Vec::new()),
                assignees: Some(Vec::new()),
            },
        )
        .await;
        let same = find(&pool, kibotos.id, number).await.unwrap().unwrap();
        assert_eq!(same, before, "a no-op patch writes nothing");
        assert_eq!(events(&pool, &kibotos, number).await, []);

        change(
            &pool,
            &kibotos,
            number,
            &bob,
            Change {
                title: Some("Crash on push"),
                body: Some("new body"),
                state: Some(IssueState::Closed),
                milestone: Edit::Set(v1.clone()),
                labels: Some(vec![bug.clone()]),
                assignees: Some(vec![reader(&carol)]),
            },
        )
        .await;
        let closed = find(&pool, kibotos.id, number).await.unwrap().unwrap();
        assert_eq!(closed.summary.title, "Crash on push");
        assert_eq!(closed.body, "new body");
        assert_eq!(closed.summary.state, IssueState::Closed);
        assert!(closed.summary.closed_at.is_some());
        assert_eq!(closed.closed_by.as_deref(), Some("bob"));
        assert_eq!(closed.summary.milestone, Some(v1.clone()));
        assert!(closed.summary.updated_at > before.summary.updated_at);

        change(
            &pool,
            &kibotos,
            number,
            &alice,
            Change {
                state: Some(IssueState::Open),
                milestone: Edit::Set(v2.clone()),
                labels: Some(vec![ui.clone()]),
                assignees: Some(vec![reader(&alice), reader(&carol)]),
                ..Change::default()
            },
        )
        .await;
        change(
            &pool,
            &kibotos,
            number,
            &alice,
            Change {
                milestone: Edit::Clear,
                ..Change::default()
            },
        )
        .await;
        let reopened = find(&pool, kibotos.id, number).await.unwrap().unwrap();
        assert_eq!(reopened.summary.state, IssueState::Open);
        assert_eq!(reopened.summary.closed_at, None);
        assert_eq!(reopened.closed_by, None);
        assert_eq!(reopened.summary.milestone, None);
        assert_eq!(reopened.summary.labels, [ui]);
        assert_eq!(reopened.summary.assignees, ["alice", "carol"]);

        let chip = |kind: fn(String, String) -> Event, chip: &LabelChip| {
            kind(chip.name.clone(), chip.color.clone())
        };
        let labelled = |name, color| Event::Labelled { name, color };
        let unlabelled = |name, color| Event::Unlabelled { name, color };
        assert_eq!(
            events(&pool, &kibotos, number).await,
            [
                Event::TitleChanged {
                    from: "Crash".into(),
                    to: "Crash on push".into()
                },
                Event::Closed,
                Event::Milestoned {
                    from: None,
                    to: Some("v1".into())
                },
                chip(labelled, &bug),
                Event::Assigned {
                    user: "carol".into()
                },
                Event::Reopened,
                Event::Milestoned {
                    from: Some("v1".into()),
                    to: Some("v2".into())
                },
                chip(unlabelled, &bug),
                chip(labelled, &label_named(&pool, &kibotos, "ui").await),
                Event::Assigned {
                    user: "alice".into()
                },
                Event::Milestoned {
                    from: Some("v2".into()),
                    to: None
                },
            ]
        );
    }

    async fn label_named(pool: &PgPool, repo: &Repo, name: &str) -> LabelChip {
        let all = labels::list(pool, repo.id).await.unwrap();
        let label = all.into_iter().find(|label| label.name == name).unwrap();
        LabelChip {
            id: label.id,
            name: label.name,
            color: label.color,
        }
    }

    #[sqlx::test]
    async fn events_keep_their_snapshot_after_the_label_is_gone(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let bug = label(&pool, &kibotos, "bug").await;
        let number = open(&pool, &kibotos, &alice, "Crash", "").await;
        change(
            &pool,
            &kibotos,
            number,
            &alice,
            Change {
                labels: Some(vec![bug.clone()]),
                ..Change::default()
            },
        )
        .await;
        assert!(labels::delete(&pool, kibotos.id, bug.id).await.unwrap());
        let issue = find(&pool, kibotos.id, number).await.unwrap().unwrap();
        assert_eq!(issue.summary.labels, []);
        assert_eq!(
            events(&pool, &kibotos, number).await,
            [Event::Labelled {
                name: "bug".into(),
                color: "#d73a4a".into()
            }]
        );
    }

    #[sqlx::test]
    async fn references_are_recorded_once_per_source_and_stay_in_the_repo(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let other = repo(&pool, &alice, "other").await;
        let first = open(&pool, &kibotos, &alice, "one", "").await;
        let second = open(&pool, &kibotos, &alice, "two", "").await;
        let elsewhere = open(&pool, &other, &alice, "one elsewhere", "").await;
        assert_eq!(elsewhere, 1);

        for _ in 0..2 {
            let mut conn = pool.acquire().await.unwrap();
            reference(
                &mut conn,
                kibotos.id,
                alice.id,
                second,
                &[first, second, 99],
            )
            .await
            .unwrap();
        }
        assert_eq!(
            events(&pool, &kibotos, first).await,
            [Event::Referenced { source: second }]
        );
        assert_eq!(
            events(&pool, &kibotos, second).await,
            [],
            "no self-reference"
        );
        assert_eq!(events(&pool, &other, elsewhere).await, []);
    }

    #[sqlx::test]
    async fn locked_issues_can_reference_each_other(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let first = open(&pool, &kibotos, &alice, "one", "").await;
        let second = open(&pool, &kibotos, &alice, "two", "").await;
        let mut edits = Vec::new();
        for (source, target) in [(first, second), (second, first)] {
            let mut tx = pool.begin().await.unwrap();
            lock(&mut tx, kibotos.id, source).await.unwrap().unwrap();
            edits.push((tx, source, target));
        }
        let tasks: Vec<_> = edits
            .into_iter()
            .map(|(mut tx, source, target)| {
                let (repo_id, actor_id) = (kibotos.id, alice.id);
                tokio::spawn(async move {
                    reference(&mut tx, repo_id, actor_id, source, &[target]).await?;
                    tx.commit().await?;
                    Ok::<_, Error>(())
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        assert_eq!(
            events(&pool, &kibotos, first).await,
            [Event::Referenced { source: second }]
        );
        assert_eq!(
            events(&pool, &kibotos, second).await,
            [Event::Referenced { source: first }]
        );
    }

    #[sqlx::test]
    async fn event_rows_are_checked_by_kind(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let number = open(&pool, &kibotos, &alice, "one", "").await;
        let issue = find(&pool, kibotos.id, number).await.unwrap().unwrap();
        for event in [
            r#"{"kind": "renamed"}"#,
            r#"{"kind": "referenced"}"#,
            r#"{"kind": "closed", "source": 2}"#,
            r"{}",
        ] {
            let err = sqlx::query(
                "insert into issue_events (repo_id, issue_id, event) values ($1, $2, $3::jsonb)",
            )
            .bind(kibotos.id)
            .bind(issue.summary.id)
            .bind(event)
            .execute(&pool)
            .await
            .expect_err(event);
            let kind = err
                .as_database_error()
                .map(sqlx::error::DatabaseError::kind);
            assert!(
                matches!(
                    kind,
                    Some(
                        sqlx::error::ErrorKind::CheckViolation
                            | sqlx::error::ErrorKind::NotNullViolation
                    )
                ),
                "{event}: {err}"
            );
        }
        let err = sqlx::query("update issues set closed_by = $2 where id = $1")
            .bind(issue.summary.id)
            .bind(alice.id)
            .execute(&pool)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|db| db.constraint()),
            Some("issues_closed_by_check")
        );
    }

    #[sqlx::test]
    async fn list_filters_by_name_and_counts_both_states(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let other = repo(&pool, &alice, "other").await;
        let bug = label(&pool, &kibotos, "Bug").await;
        let v1 = milestone(&pool, &kibotos, "V1").await;
        let crash = open(&pool, &kibotos, &alice, "Crash on push", "").await;
        let docs = open(&pool, &kibotos, &bob, "Docs", "100% wrong_ly").await;
        let typo = open(&pool, &kibotos, &bob, "Typo", "a crash in docs").await;
        open(&pool, &other, &bob, "Crash elsewhere", "").await;
        change(
            &pool,
            &kibotos,
            crash,
            &alice,
            Change {
                labels: Some(vec![bug]),
                assignees: Some(vec![reader(&carol)]),
                milestone: Edit::Set(v1),
                ..Change::default()
            },
        )
        .await;
        change(
            &pool,
            &kibotos,
            typo,
            &alice,
            Change {
                state: Some(IssueState::Closed),
                ..Change::default()
            },
        )
        .await;

        let list = |filter: Filter<'static>| {
            let pool = pool.clone();
            async move { super::list(&pool, kibotos.id, filter, 1).await.unwrap() }
        };
        let all = list(Filter::default()).await;
        assert_eq!(numbers_of(&all), [typo, docs, crash]);
        assert_eq!((all.open, all.closed, all.more), (2, 1, false));
        let opened = list(Filter {
            state: Some(IssueState::Open),
            ..Filter::default()
        })
        .await;
        assert_eq!(numbers_of(&opened), [docs, crash]);
        assert_eq!((opened.open, opened.closed), (2, 1));

        for (filter, want, counts) in [
            (
                Filter {
                    label: Some("bug"),
                    ..Filter::default()
                },
                vec![crash],
                (1, 0),
            ),
            (
                Filter {
                    assignee: Some("Carol"),
                    ..Filter::default()
                },
                vec![crash],
                (1, 0),
            ),
            (
                Filter {
                    author: Some("bob"),
                    ..Filter::default()
                },
                vec![typo, docs],
                (1, 1),
            ),
            (
                Filter {
                    milestone: Some("v1"),
                    ..Filter::default()
                },
                vec![crash],
                (1, 0),
            ),
            (
                Filter {
                    q: Some("CRASH"),
                    ..Filter::default()
                },
                vec![typo, crash],
                (1, 1),
            ),
            (
                Filter {
                    q: Some("100%"),
                    ..Filter::default()
                },
                vec![docs],
                (1, 0),
            ),
            (
                Filter {
                    q: Some("g_l"),
                    ..Filter::default()
                },
                vec![docs],
                (1, 0),
            ),
            (
                Filter {
                    q: Some("%"),
                    ..Filter::default()
                },
                vec![docs],
                (1, 0),
            ),
            (
                Filter {
                    q: Some("_"),
                    ..Filter::default()
                },
                vec![docs],
                (1, 0),
            ),
            (
                Filter {
                    q: Some("\\"),
                    ..Filter::default()
                },
                vec![],
                (0, 0),
            ),
            (
                Filter {
                    label: Some("nope"),
                    ..Filter::default()
                },
                vec![],
                (0, 0),
            ),
            (
                Filter {
                    author: Some("nobody"),
                    ..Filter::default()
                },
                vec![],
                (0, 0),
            ),
            (
                Filter {
                    author: Some("bob"),
                    q: Some("docs"),
                    ..Filter::default()
                },
                vec![typo, docs],
                (1, 1),
            ),
        ] {
            let page = list(filter).await;
            assert_eq!(numbers_of(&page), want, "{filter:?}");
            assert_eq!((page.open, page.closed), counts, "{filter:?}");
        }
    }

    #[sqlx::test]
    async fn list_pages_by_fifty_newest_first(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        for n in 0..=PAGE_SIZE {
            open(&pool, &kibotos, &alice, &format!("issue {n}"), "").await;
        }
        let first = list(&pool, kibotos.id, Filter::default(), 1).await.unwrap();
        let second = list(&pool, kibotos.id, Filter::default(), 2).await.unwrap();
        assert_eq!(first.issues.len(), 50);
        assert!(first.more);
        assert_eq!(first.issues[0].number, 51);
        assert_eq!(numbers_of(&second), [1]);
        assert!(!second.more);
        assert_eq!(second.open, 51);
    }

    #[sqlx::test]
    async fn comments_mark_edits_and_stay_inside_their_issue(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let one = open(&pool, &kibotos, &alice, "one", "").await;
        let two = open(&pool, &kibotos, &alice, "two", "").await;
        let one = find(&pool, kibotos.id, one).await.unwrap().unwrap();
        let two = find(&pool, kibotos.id, two).await.unwrap().unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let added = add_comment(&mut conn, one.summary.id, alice.id, "first")
            .await
            .unwrap();
        assert_eq!(added.author.as_deref(), Some("alice"));
        assert_eq!(added.edited_at, None);
        let touched = find(&pool, kibotos.id, one.summary.number)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(touched.summary.comments, 1);
        assert!(touched.summary.updated_at > one.summary.updated_at);

        let same = edit_comment(&mut conn, one.summary.id, added.id, "first")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(same.edited_at, None, "an unchanged body is not an edit");
        let edited = edit_comment(&mut conn, one.summary.id, added.id, "second")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(edited.body, "second");
        assert!(edited.edited_at.is_some());
        assert_eq!(
            comment(&pool, one.summary.id, added.id).await.unwrap(),
            Some(edited)
        );

        assert_eq!(
            comment(&pool, two.summary.id, added.id).await.unwrap(),
            None
        );
        assert_eq!(
            edit_comment(&mut conn, two.summary.id, added.id, "x")
                .await
                .unwrap(),
            None
        );
        assert!(
            !delete_comment(&pool, two.summary.id, added.id)
                .await
                .unwrap()
        );
        assert!(
            delete_comment(&pool, one.summary.id, added.id)
                .await
                .unwrap()
        );
        assert_eq!(
            comment(&pool, one.summary.id, added.id).await.unwrap(),
            None
        );
    }

    #[sqlx::test]
    async fn timeline_interleaves_comments_and_events_oldest_first(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let number = open(&pool, &kibotos, &alice, "one", "").await;
        let issue = find(&pool, kibotos.id, number).await.unwrap().unwrap();
        let mut conn = pool.acquire().await.unwrap();
        add_comment(&mut conn, issue.summary.id, alice.id, "before")
            .await
            .unwrap();
        change(
            &pool,
            &kibotos,
            number,
            &alice,
            Change {
                state: Some(IssueState::Closed),
                ..Change::default()
            },
        )
        .await;
        add_comment(&mut conn, issue.summary.id, alice.id, "after")
            .await
            .unwrap();
        let (items, more) = timeline(&pool, kibotos.id, issue.summary.id, 1)
            .await
            .unwrap();
        assert!(!more);
        let shape: Vec<String> = items
            .iter()
            .map(|item| match item {
                TimelineItem::Comment(comment) => comment.body.clone(),
                TimelineItem::Event(event) => {
                    assert_eq!(event.actor.as_deref(), Some("alice"));
                    format!("{:?}", event.event)
                }
            })
            .collect();
        assert_eq!(shape, ["before", "Closed", "after"]);

        for n in 0..TIMELINE_PAGE_SIZE {
            add_comment(&mut conn, issue.summary.id, alice.id, &format!("c{n}"))
                .await
                .unwrap();
        }
        let (first, more) = timeline(&pool, kibotos.id, issue.summary.id, 1)
            .await
            .unwrap();
        assert_eq!(first.len(), 100);
        assert!(more);
        let (second, more) = timeline(&pool, kibotos.id, issue.summary.id, 2)
            .await
            .unwrap();
        assert_eq!(second.len(), 3);
        assert!(!more);
    }

    #[sqlx::test]
    async fn numbers_resolve_issues_and_pull_requests_of_one_repo(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let other = repo(&pool, &alice, "other").await;
        open(&pool, &kibotos, &alice, "one", "").await;
        let mut conn = pool.acquire().await.unwrap();
        let pr = repos::next_number(&mut conn, kibotos.id).await.unwrap();
        sqlx::query(
            "insert into pull_requests (repo_id, number, title, source_branch, target_branch, head_sha) \
             values ($1, $2, 'pr', 'topic', 'main', repeat('a', 40))",
        )
        .bind(kibotos.id)
        .bind(pr)
        .execute(&pool)
        .await
        .unwrap();
        open(&pool, &other, &alice, "elsewhere", "").await;
        open(&pool, &other, &alice, "elsewhere", "").await;
        open(&pool, &other, &alice, "elsewhere", "").await;

        assert_eq!(
            numbers(&pool, kibotos.id, &[1, 2, 3]).await.unwrap(),
            [(1, "issues".to_owned()), (2, "pulls".to_owned())]
        );
        assert_eq!(numbers(&pool, kibotos.id, &[]).await.unwrap(), []);
    }

    #[sqlx::test]
    async fn assignees_must_read_a_private_repo(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let dave = fixture(&pool, "dave").await;
        let root = fixture(&pool, "root").await;
        sqlx::query("update users set is_admin = true where id = $1")
            .bind(root.id)
            .execute(&pool)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let secret = repos::insert(
            &mut conn,
            NewRepo {
                owner_id: alice.id,
                name: "secret",
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap();
        repos::set_collaborator(&pool, secret.id, bob.id, Role::Reporter)
            .await
            .unwrap();
        let names = |readers: Vec<Reader>| -> Vec<String> {
            readers.into_iter().map(|reader| reader.username).collect()
        };
        let asked = ["alice", "bob", "dave", "root", "nobody"].map(str::to_owned);
        assert_eq!(
            names(repos::readers(&mut conn, secret.id, &asked).await.unwrap()),
            ["alice", "bob", "root"]
        );
        let public = repo(&pool, &alice, "open").await;
        assert_eq!(
            names(repos::readers(&mut conn, public.id, &asked).await.unwrap()),
            ["alice", "bob", "dave", "root"]
        );
        assert_eq!(dave.username, "dave");
    }
}
