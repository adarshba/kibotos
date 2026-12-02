use std::collections::BTreeSet;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Act, Action, IssueState, may};
use kibotos_db::Edit;
use kibotos_db::issues::{
    self, Change, Comment, EventItem, Filter, IssuePage, IssueSummary, NewIssue,
};
use kibotos_db::labels::{self, LabelChip, MilestoneRef};
use kibotos_db::repos::{self, Reader, Repo, RepoAccess};
use kibotos_db::users;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::{IntoParams, ToSchema};

use super::{Json, Page, Path, Query, check_len, check_required, state_filter};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};
use crate::render::{self, Links, Refs, Resolved};

const MAX_TITLE: usize = 255;
const MAX_BODY: usize = 65_536;
const MAX_QUERY: usize = 200;
const MAX_NAME: usize = 255;
const MAX_USERNAME: usize = 63;
const MAX_LABELS: usize = 20;
const MAX_ASSIGNEES: usize = 10;

#[derive(Debug, Serialize, ToSchema)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the wire shape: one flag per action the issue page offers"
)]
pub struct Can {
    edit: bool,
    set_state: bool,
    triage: bool,
    comment: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Issue {
    #[serde(flatten)]
    summary: IssueSummary,
    body: String,
    html: String,
    #[schema(required = true)]
    closed_by: Option<String>,
    can: Can,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CommentItem {
    #[serde(flatten)]
    comment: Comment,
    html: String,
    can_edit: bool,
    can_delete: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineItem {
    Comment(CommentItem),
    Event(EventItem),
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Timeline {
    items: Vec<TimelineItem>,
    more: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Rendered {
    html: String,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct IssueFilter {
    /// open, closed or all; open when absent
    state: Option<String>,
    /// Label name, any case
    label: Option<String>,
    /// Assignee username
    assignee: Option<String>,
    /// Author username
    author: Option<String>,
    /// Milestone title, any case
    milestone: Option<String>,
    /// Text in the title or body
    q: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct IssueRequest {
    title: String,
    #[serde(default)]
    body: Option<String>,
    /// Label ids; needs developer or above
    #[serde(default)]
    labels: Option<Vec<i64>>,
    /// Usernames; needs developer or above
    #[serde(default)]
    assignees: Option<Vec<String>>,
    /// Milestone id; needs developer or above
    #[serde(default)]
    milestone: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct IssueUpdateRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    state: Option<IssueState>,
    /// An id sets it, null clears it, absent keeps it
    #[serde(default)]
    #[schema(value_type = Option<i64>)]
    milestone: Edit<i64>,
    /// Replaces the label set
    #[serde(default)]
    labels: Option<Vec<i64>>,
    /// Replaces the assignee set
    #[serde(default)]
    assignees: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CommentRequest {
    pub(super) body: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MarkdownRequest {
    text: String,
}

pub(super) fn allow(auth: &Auth, access: &RepoAccess, own: bool, act: Act) -> Result<(), AppError> {
    auth.require(Action::Write)?;
    if may(access.repo.visibility, access.role, own, act) {
        Ok(())
    } else {
        Err(AppError::Forbidden)
    }
}

pub(super) fn can(auth: Option<&Auth>, access: &RepoAccess, own: bool, act: Act) -> bool {
    auth.is_some_and(|auth| allow(auth, access, own, act).is_ok())
}

pub(super) fn owns(auth: Option<&Auth>, author: Option<i64>) -> bool {
    auth.is_some_and(|auth| author == Some(auth.user.id))
}

fn links(repo: &Repo, images: Arc<[u8]>) -> Links {
    Links {
        owner: repo.owner.clone(),
        name: repo.name.clone(),
        rev: repo.default_branch.clone(),
        commit: repo.default_branch.clone(),
        images,
    }
}

pub(super) async fn discussion(
    state: &AppState,
    repo: &Repo,
    texts: Vec<String>,
) -> Result<Vec<String>, AppError> {
    let (texts, refs) = tokio::task::spawn_blocking(move || {
        let refs: Vec<Refs> = texts.iter().map(|text| render::scan(text)).collect();
        (texts, refs)
    })
    .await?;
    let resolved = resolve(state, repo.id, refs).await?;
    let links = links(repo, state.image_key().await?);
    Ok(tokio::task::spawn_blocking(move || {
        texts
            .iter()
            .map(|text| render::discussion(text, &links, &resolved))
            .collect()
    })
    .await?)
}

async fn resolve(state: &AppState, repo_id: i64, refs: Vec<Refs>) -> Result<Resolved, AppError> {
    let mut numbers = BTreeSet::new();
    let mut names = BTreeSet::new();
    for refs in refs {
        numbers.extend(refs.numbers);
        names.extend(refs.users);
    }
    let mut resolved = Resolved::default();
    if !numbers.is_empty() {
        let numbers: Vec<i64> = numbers.into_iter().collect();
        resolved.numbers = issues::numbers(&state.db, repo_id, &numbers)
            .await?
            .into_iter()
            .collect();
    }
    if !names.is_empty() {
        let names: Vec<String> = names.into_iter().collect();
        resolved.users = users::existing(&state.db, &names)
            .await?
            .into_iter()
            .collect();
    }
    Ok(resolved)
}

async fn present_issue(
    state: &AppState,
    access: &RepoAccess,
    auth: Option<&Auth>,
    number: i64,
) -> Result<Issue, AppError> {
    let issue = issues::find(&state.db, access.repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    let html = discussion(state, &access.repo, vec![issue.body.clone()])
        .await?
        .remove(0);
    let own = owns(auth, issue.summary.author_id);
    Ok(Issue {
        html,
        can: Can {
            edit: can(auth, access, own, Act::Edit),
            set_state: can(auth, access, own, Act::SetState),
            triage: can(auth, access, own, Act::Triage),
            comment: can(auth, access, own, Act::Comment),
        },
        summary: issue.summary,
        body: issue.body,
        closed_by: issue.closed_by,
    })
}

fn comment_item(
    auth: Option<&Auth>,
    access: &RepoAccess,
    comment: Comment,
    html: String,
) -> CommentItem {
    let own = owns(auth, comment.author_id);
    CommentItem {
        html,
        can_edit: can(auth, access, own, Act::EditComment),
        can_delete: can(auth, access, own, Act::DeleteComment),
        comment,
    }
}

async fn issue_id(state: &AppState, access: &RepoAccess, number: i64) -> Result<i64, AppError> {
    let issue = issues::find(&state.db, access.repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(issue.summary.id)
}

async fn label_chips(
    conn: &mut PgConnection,
    repo_id: i64,
    ids: &[i64],
) -> Result<Vec<LabelChip>, AppError> {
    let ids: Vec<i64> = ids
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if ids.len() > MAX_LABELS {
        return Err(AppError::invalid(
            "labels",
            format!("an issue takes at most {MAX_LABELS} labels"),
        ));
    }
    let chips = labels::chips(conn, repo_id, &ids).await?;
    if chips.len() != ids.len() {
        return Err(AppError::invalid("labels", "no label with that id here"));
    }
    Ok(chips)
}

async fn assignees(
    conn: &mut PgConnection,
    repo_id: i64,
    names: &[String],
) -> Result<Vec<Reader>, AppError> {
    for name in names {
        check_len("assignees", name, MAX_USERNAME)?;
    }
    let names: Vec<String> = names
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if names.len() > MAX_ASSIGNEES {
        return Err(AppError::invalid(
            "assignees",
            format!("an issue takes at most {MAX_ASSIGNEES} assignees"),
        ));
    }
    let readers = repos::readers(conn, repo_id, &names).await?;
    if let Some(missing) = names
        .iter()
        .find(|name| !readers.iter().any(|reader| &reader.username == *name))
    {
        return Err(AppError::invalid(
            "assignees",
            format!("{missing} is not a user who can read this repository"),
        ));
    }
    Ok(readers)
}

async fn milestone(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
) -> Result<MilestoneRef, AppError> {
    labels::milestone_ref(conn, repo_id, id)
        .await?
        .ok_or_else(|| AppError::invalid("milestone", "no milestone with that id here"))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/issues",
    operation_id = "list_issues",
    tag = "issues",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        IssueFilter,
        Page,
    ),
    responses(
        (status = 200, description = "Issues newest first, 50 a page; open and closed count every filter but state, and an unknown name matches nothing", body = IssuePage),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid state, page, q or a name", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(filter): Query<IssueFilter>,
    Query(page): Query<Page>,
) -> Result<Json<IssuePage>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let state_is = state_filter(filter.state.as_deref(), IssueState::Open)?;
    let page = page.number()?;
    for (field, value) in [
        ("label", &filter.label),
        ("assignee", &filter.assignee),
        ("author", &filter.author),
        ("milestone", &filter.milestone),
    ] {
        if let Some(value) = value {
            check_len(field, value, MAX_NAME)?;
        }
    }
    if let Some(q) = &filter.q {
        check_len("q", q, MAX_QUERY)?;
    }
    let found = issues::list(
        &state.db,
        access.repo.id,
        Filter {
            state: state_is,
            label: filter.label.as_deref(),
            assignee: filter.assignee.as_deref(),
            author: filter.author.as_deref(),
            milestone: filter.milestone.as_deref(),
            q: filter.q.as_deref().filter(|q| !q.is_empty()),
        },
        page,
    )
    .await?;
    Ok(Json(found))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/issues",
    operation_id = "create_issue",
    tag = "issues",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = IssueRequest,
    responses(
        (status = 201, description = "Issue opened with the next number; #N in the body adds a referenced event to issue N", body = Issue),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: labels, assignees or a milestone below developer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid title, body, labels, assignees or milestone", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<IssueRequest>,
) -> Result<(StatusCode, Json<Issue>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    allow(&auth, &access, false, Act::Open)?;
    let label_ids = request.labels.unwrap_or_default();
    let usernames = request.assignees.unwrap_or_default();
    if !label_ids.is_empty() || !usernames.is_empty() || request.milestone.is_some() {
        allow(&auth, &access, false, Act::Triage)?;
    }
    check_required("title", &request.title, MAX_TITLE)?;
    let body = request.body.unwrap_or_default();
    check_len("body", &body, MAX_BODY)?;

    let repo_id = access.repo.id;
    let mut tx = state.db.begin().await?;
    let label_ids: Vec<i64> = label_chips(&mut tx, repo_id, &label_ids)
        .await?
        .into_iter()
        .map(|chip| chip.id)
        .collect();
    let assignee_ids: Vec<i64> = assignees(&mut tx, repo_id, &usernames)
        .await?
        .into_iter()
        .map(|reader| reader.id)
        .collect();
    let milestone_id = match request.milestone {
        Some(id) => Some(milestone(&mut tx, repo_id, id).await?.id),
        None => None,
    };
    let number = issues::create(
        &mut tx,
        NewIssue {
            repo_id,
            author_id: auth.user.id,
            title: &request.title,
            body: &body,
            milestone: milestone_id,
            labels: &label_ids,
            assignees: &assignee_ids,
        },
    )
    .await?;
    issues::reference(
        &mut tx,
        repo_id,
        auth.user.id,
        number,
        &render::scan(&body).numbers,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        repo = repo_id,
        issue = number,
        by = auth.user.id,
        "issue opened"
    );
    let issue = present_issue(&state, &access, Some(&auth), number).await?;
    Ok((StatusCode::CREATED, Json(issue)))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/issues/{number}",
    operation_id = "show_issue",
    tag = "issues",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Issue number"),
    ),
    responses(
        (status = 200, description = "The issue, its body rendered, and what you may do to it", body = Issue),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the issue", body = ErrorBody),
    )
)]
pub async fn show(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, number)): Path<(String, String, i64)>,
) -> Result<Json<Issue>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    Ok(Json(
        present_issue(&state, &access, auth.as_ref(), number).await?,
    ))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/issues/{number}",
    operation_id = "update_issue",
    tag = "issues",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Issue number"),
    ),
    request_body = IssueUpdateRequest,
    responses(
        (status = 200, description = "Updated issue; each changed field adds a timeline event, unchanged ones add none", body = Issue),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: title, body or state of someone else's issue below developer, labels, assignees or milestone below developer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the issue", body = ErrorBody),
        (status = 422, description = "invalid title, body, labels, assignees or milestone", body = ErrorBody),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Json(request): Json<IssueUpdateRequest>,
) -> Result<Json<Issue>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let repo_id = access.repo.id;
    let mut tx = state.db.begin().await?;
    let current = issues::lock(&mut tx, repo_id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    let own = current.author_id == Some(auth.user.id);
    auth.require(Action::Write)?;
    if request.title.is_some() || request.body.is_some() {
        allow(&auth, &access, own, Act::Edit)?;
    }
    if request.state.is_some() {
        allow(&auth, &access, own, Act::SetState)?;
    }
    if request.milestone != Edit::Keep || request.labels.is_some() || request.assignees.is_some() {
        allow(&auth, &access, own, Act::Triage)?;
    }
    if let Some(title) = &request.title {
        check_required("title", title, MAX_TITLE)?;
    }
    if let Some(body) = &request.body {
        check_len("body", body, MAX_BODY)?;
    }
    let labels = match &request.labels {
        Some(ids) => Some(label_chips(&mut tx, repo_id, ids).await?),
        None => None,
    };
    let assignees = match &request.assignees {
        Some(names) => Some(assignees(&mut tx, repo_id, names).await?),
        None => None,
    };
    let milestone = match request.milestone {
        Edit::Set(id) => Edit::Set(milestone(&mut tx, repo_id, id).await?),
        Edit::Clear => Edit::Clear,
        Edit::Keep => Edit::Keep,
    };
    issues::update(
        &mut tx,
        repo_id,
        auth.user.id,
        &current,
        Change {
            title: request.title.as_deref(),
            body: request.body.as_deref(),
            state: request.state,
            milestone,
            labels,
            assignees,
        },
    )
    .await?;
    if let Some(body) = &request.body {
        issues::reference(
            &mut tx,
            repo_id,
            auth.user.id,
            number,
            &render::scan(body).numbers,
        )
        .await?;
    }
    tx.commit().await?;
    tracing::info!(
        repo = repo_id,
        issue = number,
        by = auth.user.id,
        "issue updated"
    );
    Ok(Json(
        present_issue(&state, &access, Some(&auth), number).await?,
    ))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/issues/{number}/timeline",
    tag = "issues",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Issue number"),
        Page,
    ),
    responses(
        (status = 200, description = "Comments and events oldest first, 100 a page", body = Timeline),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the issue", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn timeline(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Query(page): Query<Page>,
) -> Result<Json<Timeline>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let page = page.number()?;
    let id = issue_id(&state, &access, number).await?;
    let (items, more) = issues::timeline(&state.db, access.repo.id, id, page).await?;
    let bodies: Vec<String> = items
        .iter()
        .filter_map(|item| match item {
            issues::TimelineItem::Comment(comment) => Some(comment.body.clone()),
            issues::TimelineItem::Event(_) => None,
        })
        .collect();
    let mut html = discussion(&state, &access.repo, bodies).await?.into_iter();
    let items = items
        .into_iter()
        .map(|item| match item {
            issues::TimelineItem::Comment(comment) => TimelineItem::Comment(comment_item(
                auth.as_ref(),
                &access,
                comment,
                html.next().unwrap_or_default(),
            )),
            issues::TimelineItem::Event(event) => TimelineItem::Event(event),
        })
        .collect();
    Ok(Json(Timeline { items, more }))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/issues/{number}/comments",
    operation_id = "create_comment",
    tag = "issues",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Issue number"),
    ),
    request_body = CommentRequest,
    responses(
        (status = 201, description = "The new comment as a timeline item", body = TimelineItem),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the issue", body = ErrorBody),
        (status = 422, description = "invalid body", body = ErrorBody),
    )
)]
pub async fn comment(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Json(request): Json<CommentRequest>,
) -> Result<(StatusCode, Json<TimelineItem>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let id = issue_id(&state, &access, number).await?;
    allow(&auth, &access, false, Act::Comment)?;
    check_required("body", &request.body, MAX_BODY)?;
    let mut tx = state.db.begin().await?;
    let comment = issues::add_comment(&mut tx, id, auth.user.id, &request.body).await?;
    issues::reference(
        &mut tx,
        access.repo.id,
        auth.user.id,
        number,
        &render::scan(&comment.body).numbers,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        repo = access.repo.id,
        issue = number,
        comment = comment.id,
        by = auth.user.id,
        "comment added"
    );
    let html = discussion(&state, &access.repo, vec![comment.body.clone()])
        .await?
        .remove(0);
    let item = comment_item(Some(&auth), &access, comment, html);
    Ok((StatusCode::CREATED, Json(TimelineItem::Comment(item))))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/issues/{number}/comments/{id}",
    operation_id = "update_comment",
    tag = "issues",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Issue number"),
        ("id" = i64, Path, description = "Comment id"),
    ),
    request_body = CommentRequest,
    responses(
        (status = 200, description = "The edited comment; edited_at is set once the body changes", body = TimelineItem),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not your comment, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the issue, or a comment of this issue", body = ErrorBody),
        (status = 422, description = "invalid body", body = ErrorBody),
    )
)]
pub async fn edit_comment(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number, id)): Path<(String, String, i64, i64)>,
    Json(request): Json<CommentRequest>,
) -> Result<Json<TimelineItem>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let issue = issue_id(&state, &access, number).await?;
    let found = issues::comment(&state.db, issue, id)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        owns(Some(&auth), found.author_id),
        Act::EditComment,
    )?;
    check_required("body", &request.body, MAX_BODY)?;
    let mut tx = state.db.begin().await?;
    let comment = issues::edit_comment(&mut tx, issue, id, &request.body)
        .await?
        .ok_or(AppError::NotFound)?;
    issues::reference(
        &mut tx,
        access.repo.id,
        auth.user.id,
        number,
        &render::scan(&comment.body).numbers,
    )
    .await?;
    tx.commit().await?;
    let html = discussion(&state, &access.repo, vec![comment.body.clone()])
        .await?
        .remove(0);
    let item = comment_item(Some(&auth), &access, comment, html);
    Ok(Json(TimelineItem::Comment(item)))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/issues/{number}/comments/{id}",
    operation_id = "delete_comment",
    tag = "issues",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Issue number"),
        ("id" = i64, Path, description = "Comment id"),
    ),
    responses(
        (status = 204, description = "Comment deleted"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: someone else's comment below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the issue, or a comment of this issue", body = ErrorBody),
    )
)]
pub async fn delete_comment(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number, id)): Path<(String, String, i64, i64)>,
) -> Result<StatusCode, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let issue = issue_id(&state, &access, number).await?;
    let found = issues::comment(&state.db, issue, id)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        owns(Some(&auth), found.author_id),
        Act::DeleteComment,
    )?;
    if !issues::delete_comment(&state.db, issue, id).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(
        repo = access.repo.id,
        issue = number,
        comment = id,
        by = auth.user.id,
        "comment deleted"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/markdown",
    tag = "issues",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = MarkdownRequest,
    responses(
        (status = 200, description = "The text rendered exactly as a saved comment would be", body = Rendered),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid text", body = ErrorBody),
    )
)]
pub async fn markdown(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<MarkdownRequest>,
) -> Result<Json<Rendered>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    check_required("text", &request.text, MAX_BODY)?;
    Ok(Json(Rendered {
        html: discussion(&state, &access.repo, vec![request.text])
            .await?
            .remove(0),
    }))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::{Call, TestApp, unknown};

    struct Team {
        app: TestApp,
        alice: String,
        bob: String,
        carol: String,
        dave: String,
    }

    async fn team(db: PgPool, visibility: &str) -> Team {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let carol = app.signup("carol").await;
        let dave = app.signup("dave").await;
        app.repo(&alice, "kibotos", visibility).await;
        for (user, role) in [("bob", "developer"), ("carol", "reporter")] {
            let reply = app
                .put(&format!("/repos/alice/kibotos/collaborators/{user}"))
                .cookie(&alice)
                .json(json!({ "role": role }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        }
        Team {
            app,
            alice,
            bob,
            carol,
            dave,
        }
    }

    async fn open(app: &TestApp, cookie: &str, body: Value) -> Value {
        let reply = app
            .post("/repos/alice/kibotos/issues")
            .cookie(cookie)
            .json(body)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json
    }

    async fn label(app: &TestApp, cookie: &str, name: &str) -> i64 {
        let reply = app
            .post("/repos/alice/kibotos/labels")
            .cookie(cookie)
            .json(json!({ "name": name, "color": "#d73a4a" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json["id"].as_i64().unwrap()
    }

    async fn milestone(app: &TestApp, cookie: &str, title: &str) -> i64 {
        let reply = app
            .post("/repos/alice/kibotos/milestones")
            .cookie(cookie)
            .json(json!({ "title": title }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json["id"].as_i64().unwrap()
    }

    async fn timeline(app: &TestApp, cookie: &str, number: i64) -> Vec<Value> {
        let reply = app
            .get(&format!("/repos/alice/kibotos/issues/{number}/timeline"))
            .cookie(cookie)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        reply.json["items"].as_array().unwrap().clone()
    }

    fn numbers(page: &Value) -> Vec<i64> {
        page["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|issue| issue["number"].as_i64().unwrap())
            .collect()
    }

    #[sqlx::test]
    async fn open_issues_and_list_them_with_counts(db: PgPool) {
        let Team {
            app,
            alice,
            carol,
            bob,
            ..
        } = team(db, "private").await;
        let empty = app
            .get("/repos/alice/kibotos/issues")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(
            (empty.status, &empty.json),
            (
                StatusCode::OK,
                &json!({ "issues": [], "more": false, "open": 0, "closed": 0 })
            )
        );

        let issue = open(
            &app,
            &carol,
            json!({ "title": "Crash on push", "body": "it *breaks*" }),
        )
        .await;
        assert_eq!(issue["number"], 1);
        assert_eq!(issue["state"], "open");
        assert_eq!(issue["author"], "carol");
        assert_eq!(issue["html"], "<p>it <em>breaks</em></p>\n");
        assert_eq!(issue["closed_by"], Value::Null);
        assert_eq!(
            issue["can"],
            json!({ "edit": true, "set_state": true, "triage": false, "comment": true })
        );
        let repo = app.get("/repos/alice/kibotos").cookie(&carol).send().await;
        assert_eq!(repo.json["open_issues"], 1);

        let as_bob = app
            .get("/repos/alice/kibotos/issues/1")
            .cookie(&bob)
            .send()
            .await;
        assert_eq!(
            as_bob.json["can"],
            json!({ "edit": true, "set_state": true, "triage": true, "comment": true })
        );
        let second = open(&app, &bob, json!({ "title": "Docs" })).await;
        assert_eq!(
            (second["number"].as_i64(), &second["body"]),
            (Some(2), &json!(""))
        );
        let as_carol = app
            .get("/repos/alice/kibotos/issues/2")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(
            as_carol.json["can"],
            json!({ "edit": false, "set_state": false, "triage": false, "comment": true })
        );

        let list = app
            .get("/repos/alice/kibotos/issues")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(numbers(&list.json), [2, 1]);
        assert_eq!(list.json["issues"][1]["title"], "Crash on push");
        assert!(list.json["issues"][1].get("body").is_none());
    }

    #[sqlx::test]
    async fn triage_sets_labels_assignees_and_milestone_with_events(db: PgPool) {
        let Team {
            app,
            alice,
            bob,
            carol,
            ..
        } = team(db, "private").await;
        let bug = label(&app, &bob, "bug").await;
        let v1 = milestone(&app, &bob, "v1").await;
        open(&app, &carol, json!({ "title": "Crash" })).await;

        let reply = app
            .patch("/repos/alice/kibotos/issues/1")
            .cookie(&bob)
            .json(json!({ "labels": [bug], "assignees": ["carol"], "milestone": v1 }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(
            reply.json["labels"],
            json!([{ "id": bug, "name": "bug", "color": "#d73a4a" }])
        );
        assert_eq!(reply.json["assignees"], json!(["carol"]));
        assert_eq!(reply.json["milestone"], json!({ "id": v1, "title": "v1" }));

        let again = app
            .patch("/repos/alice/kibotos/issues/1")
            .cookie(&bob)
            .json(json!({ "labels": [bug, bug], "assignees": ["carol"], "milestone": v1 }))
            .send()
            .await;
        assert_eq!(again.status, StatusCode::OK);
        let cleared = app
            .patch("/repos/alice/kibotos/issues/1")
            .cookie(&alice)
            .json(json!({ "milestone": null }))
            .send()
            .await;
        assert_eq!(cleared.json["milestone"], Value::Null);
        assert_eq!(
            cleared.json["labels"].as_array().unwrap().len(),
            1,
            "absent keeps"
        );

        let events: Vec<Value> = timeline(&app, &carol, 1)
            .await
            .into_iter()
            .map(|item| {
                assert_eq!(item["kind"], "event");
                item["event"].clone()
            })
            .collect();
        assert_eq!(
            events,
            [
                json!({ "kind": "milestoned", "from": null, "to": "v1" }),
                json!({ "kind": "labelled", "name": "bug", "color": "#d73a4a" }),
                json!({ "kind": "assigned", "user": "carol" }),
                json!({ "kind": "milestoned", "from": "v1", "to": null }),
            ]
        );

        let reply = app
            .post("/repos/alice/kibotos/issues")
            .cookie(&bob)
            .json(json!({ "title": "Triaged", "labels": [bug], "assignees": ["bob"], "milestone": v1 }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);
        assert_eq!(reply.json["assignees"], json!(["bob"]));
        assert_eq!(
            timeline(&app, &bob, 2).await,
            Vec::<Value>::new(),
            "no events at creation"
        );

        let list = |query: &'static str| {
            let app = &app;
            let alice = alice.clone();
            async move {
                app.get(&format!("/repos/alice/kibotos/issues{query}"))
                    .cookie(&alice)
                    .send()
                    .await
                    .json
            }
        };
        assert_eq!(numbers(&list("?label=BUG").await), [2, 1]);
        assert_eq!(numbers(&list("?assignee=carol").await), [1]);
        assert_eq!(numbers(&list("?author=bob").await), [2]);
        assert_eq!(numbers(&list("?milestone=v1").await), [2]);
        assert_eq!(numbers(&list("?q=crash").await), [1]);
        assert_eq!(numbers(&list("?label=nope").await), Vec::<i64>::new());
        let row = &list("?assignee=carol").await["issues"][0];
        assert_eq!(row["labels"][0]["name"], "bug");
        assert_eq!(row["comments"], 0);
    }

    #[sqlx::test]
    async fn authors_edit_and_close_their_own_issues_only(db: PgPool) {
        let Team {
            app, bob, carol, ..
        } = team(db, "private").await;
        open(&app, &carol, json!({ "title": "Mine" })).await;
        open(&app, &bob, json!({ "title": "Bobs" })).await;

        let renamed = app
            .patch("/repos/alice/kibotos/issues/1")
            .cookie(&carol)
            .json(json!({ "title": "Mine, renamed", "body": "now with #2" }))
            .send()
            .await;
        assert_eq!(renamed.status, StatusCode::OK, "{renamed:?}");
        assert_eq!(renamed.json["title"], "Mine, renamed");
        let closed = app
            .patch("/repos/alice/kibotos/issues/1")
            .cookie(&carol)
            .json(json!({ "state": "closed" }))
            .send()
            .await;
        assert_eq!(
            (&closed.json["state"], &closed.json["closed_by"]),
            (&json!("closed"), &json!("carol"))
        );
        assert!(closed.json["closed_at"].is_string());
        let list = app
            .get("/repos/alice/kibotos/issues?state=closed")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(numbers(&list.json), [1]);
        assert_eq!(
            (list.json["open"].as_i64(), list.json["closed"].as_i64()),
            (Some(1), Some(1))
        );
        let all = app
            .get("/repos/alice/kibotos/issues?state=all")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(numbers(&all.json), [2, 1]);
        let reopened = app
            .patch("/repos/alice/kibotos/issues/1")
            .cookie(&carol)
            .json(json!({ "state": "open" }))
            .send()
            .await;
        assert_eq!(reopened.json["closed_by"], Value::Null);

        for body in [
            json!({ "state": "closed" }),
            json!({ "title": "taken over" }),
            json!({ "labels": [] }),
            json!({ "milestone": null }),
        ] {
            let reply = app
                .patch("/repos/alice/kibotos/issues/2")
                .cookie(&carol)
                .json(body.clone())
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{body}"
            );
        }
        let reply = app
            .patch("/repos/alice/kibotos/issues/1")
            .cookie(&carol)
            .json(json!({ "assignees": ["carol"] }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "authors cannot triage");

        let events: Vec<Value> = timeline(&app, &carol, 1)
            .await
            .into_iter()
            .map(|item| item["event"]["kind"].clone())
            .collect();
        assert_eq!(events, ["title_changed", "closed", "reopened"]);
        let referenced = timeline(&app, &carol, 2).await;
        assert_eq!(
            referenced[0]["event"],
            json!({ "kind": "referenced", "source": 1 })
        );
        assert_eq!(referenced[0]["actor"], "carol");
    }

    #[sqlx::test]
    async fn references_and_mentions_link_only_what_exists_here(db: PgPool) {
        let Team {
            app, alice, bob, ..
        } = team(db, "public").await;
        app.repo(&alice, "other", "public").await;
        for _ in 0..5 {
            let reply = app
                .post("/repos/alice/other/issues")
                .cookie(&alice)
                .json(json!({ "title": "elsewhere" }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::CREATED);
        }
        open(&app, &alice, json!({ "title": "Crash on push" })).await;
        let issue = open(
            &app,
            &bob,
            json!({ "title": "Dup", "body": "dup of #1, cc @carol, see #5 and #99, ask @nobody" }),
        )
        .await;
        let html = issue["html"].as_str().unwrap();
        for want in [
            r#"<a href="/alice/kibotos/issues/1" rel="noopener noreferrer">#1</a>"#,
            r#"<a href="/carol" rel="noopener noreferrer">@carol</a>"#,
            "see #5 and #99, ask @nobody",
        ] {
            assert!(html.contains(want), "{want} not in {html}");
        }
        let referenced = timeline(&app, &alice, 1).await;
        assert_eq!(referenced.len(), 1);
        assert_eq!(
            referenced[0]["event"],
            json!({ "kind": "referenced", "source": 2 })
        );

        let reply = app
            .post("/repos/alice/kibotos/issues/2/comments")
            .cookie(&bob)
            .json(json!({ "body": "again #1 and #2" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);
        assert_eq!(
            timeline(&app, &alice, 1).await.len(),
            1,
            "one event per source"
        );

        let preview = app
            .post("/repos/alice/kibotos/markdown")
            .cookie(&bob)
            .json(json!({ "text": "see #1 and #2, @alice" }))
            .send()
            .await;
        assert_eq!(preview.status, StatusCode::OK);
        assert_eq!(
            preview.json["html"],
            "<p>see <a href=\"/alice/kibotos/issues/1\" rel=\"noopener noreferrer\">#1</a> and \
             <a href=\"/alice/kibotos/issues/2\" rel=\"noopener noreferrer\">#2</a>, \
             <a href=\"/alice\" rel=\"noopener noreferrer\">@alice</a></p>\n"
        );
    }

    #[sqlx::test]
    async fn comments_follow_author_and_maintainer_rules(db: PgPool) {
        let Team {
            app,
            alice,
            bob,
            carol,
            ..
        } = team(db, "private").await;
        open(&app, &carol, json!({ "title": "One" })).await;
        open(&app, &carol, json!({ "title": "Two" })).await;
        let comment = |cookie: &str, body: &str| {
            app.post("/repos/alice/kibotos/issues/1/comments")
                .cookie(cookie)
                .json(json!({ "body": body }))
        };
        let carols = comment(&carol, "first **take**").send().await;
        assert_eq!(carols.status, StatusCode::CREATED, "{carols:?}");
        assert_eq!(carols.json["kind"], "comment");
        assert_eq!(carols.json["author"], "carol");
        assert_eq!(carols.json["html"], "<p>first <strong>take</strong></p>\n");
        assert_eq!(carols.json["edited_at"], Value::Null);
        assert_eq!(
            (&carols.json["can_edit"], &carols.json["can_delete"]),
            (&json!(true), &json!(true))
        );
        let bobs = comment(&bob, "from bob").send().await;
        let carol_id = carols.json["id"].as_i64().unwrap();
        let bob_id = bobs.json["id"].as_i64().unwrap();

        let edited = app
            .patch(&format!(
                "/repos/alice/kibotos/issues/1/comments/{carol_id}"
            ))
            .cookie(&carol)
            .json(json!({ "body": "second take" }))
            .send()
            .await;
        assert_eq!(edited.status, StatusCode::OK);
        assert_eq!(edited.json["body"], "second take");
        assert!(edited.json["edited_at"].is_string());

        let items = timeline(&app, &carol, 1).await;
        assert_eq!(items.len(), 2);
        assert_eq!(
            (&items[1]["can_edit"], &items[1]["can_delete"]),
            (&json!(false), &json!(false))
        );
        let as_alice = timeline(&app, &alice, 1).await;
        assert_eq!(
            (&as_alice[1]["can_edit"], &as_alice[1]["can_delete"]),
            (&json!(false), &json!(true))
        );
        let issue = app
            .get("/repos/alice/kibotos/issues/1")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(issue.json["comments"], 2);

        let bobs_path = format!("/repos/alice/kibotos/issues/1/comments/{bob_id}");
        let reply = app
            .patch(&bobs_path)
            .cookie(&carol)
            .json(json!({ "body": "x" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        let reply = app
            .patch(&bobs_path)
            .cookie(&alice)
            .json(json!({ "body": "x" }))
            .send()
            .await;
        assert_eq!(
            reply.status,
            StatusCode::FORBIDDEN,
            "maintainers delete but never rewrite"
        );
        assert_eq!(
            app.delete(&bobs_path).cookie(&carol).send().await.status,
            StatusCode::FORBIDDEN
        );
        for path in [
            format!("/repos/alice/kibotos/issues/2/comments/{bob_id}"),
            "/repos/alice/kibotos/issues/1/comments/999999".to_owned(),
            format!("/repos/alice/kibotos/issues/3/comments/{bob_id}"),
        ] {
            let reply = app
                .patch(&path)
                .cookie(&bob)
                .json(json!({ "body": "x" }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path}");
            assert_eq!(
                app.delete(&path).cookie(&bob).send().await.status,
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }
        assert_eq!(
            app.delete(&bobs_path).cookie(&alice).send().await.status,
            StatusCode::NO_CONTENT
        );
        let reply = app
            .delete(&format!(
                "/repos/alice/kibotos/issues/1/comments/{carol_id}"
            ))
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(timeline(&app, &carol, 1).await, Vec::<Value>::new());
    }

    fn writes(app: &TestApp) -> [Call<'_>; 6] {
        [
            app.post("/repos/alice/kibotos/issues")
                .json(json!({ "title": "t" })),
            app.patch("/repos/alice/kibotos/issues/1")
                .json(json!({ "title": "t" })),
            app.post("/repos/alice/kibotos/issues/1/comments")
                .json(json!({ "body": "b" })),
            app.patch("/repos/alice/kibotos/issues/1/comments/1")
                .json(json!({ "body": "b" })),
            app.delete("/repos/alice/kibotos/issues/1/comments/1"),
            app.post("/repos/alice/kibotos/markdown")
                .json(json!({ "text": "t" })),
        ]
    }

    #[sqlx::test]
    async fn writes_need_a_signed_in_writer_who_can_read(db: PgPool) {
        let Team {
            app,
            alice,
            carol,
            dave,
            ..
        } = team(db, "private").await;
        open(&app, &carol, json!({ "title": "One" })).await;
        let read = app.token(&carol, &["repo:read"]).await;
        let write = app.token(&carol, &["repo:write"]).await;

        for call in writes(&app) {
            assert_eq!(call.send().await.status, StatusCode::UNAUTHORIZED);
        }
        for call in writes(&app).map(|call| call.cookie(&dave)) {
            let reply = call.send().await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::NOT_FOUND, "not_found")
            );
        }
        let mut statuses = Vec::new();
        for call in writes(&app).map(|call| call.bearer(&read)) {
            statuses.push(call.send().await.status);
        }
        assert_eq!(
            statuses,
            [
                StatusCode::FORBIDDEN,
                StatusCode::FORBIDDEN,
                StatusCode::FORBIDDEN,
                StatusCode::NOT_FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::OK,
            ],
            "a repo:read token reads and previews but never writes"
        );
        let reply = app
            .post("/repos/alice/kibotos/issues/1/comments")
            .bearer(&write)
            .json(json!({ "body": "by token" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);
        let shown = app
            .get("/repos/alice/kibotos/issues/1")
            .bearer(&read)
            .send()
            .await;
        assert_eq!(
            shown.json["can"]["comment"], false,
            "a read token can't act"
        );

        for route in [
            "/issues",
            "/issues/1",
            "/issues/1/timeline",
            "/labels",
            "/milestones",
            "/members",
        ] {
            let path = format!("/repos/alice/kibotos{route}");
            assert_eq!(
                app.get(&path).cookie(&dave).send().await.status,
                StatusCode::NOT_FOUND,
                "{route}"
            );
            assert_eq!(
                app.get(&path).send().await.status,
                StatusCode::NOT_FOUND,
                "{route}"
            );
            assert_eq!(
                app.get(&path).cookie(&alice).send().await.status,
                StatusCode::OK,
                "{route}"
            );
        }
        assert_eq!(
            app.get("/repos/alice/kibotos/issues/2")
                .cookie(&alice)
                .send()
                .await
                .status,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test]
    async fn public_issues_are_readable_by_anyone_and_open_to_any_user(db: PgPool) {
        let Team { app, dave, .. } = team(db, "public").await;
        let issue = open(&app, &dave, json!({ "title": "From outside" })).await;
        assert_eq!(issue["can"]["triage"], false);
        let anonymous = app.get("/repos/alice/kibotos/issues/1").send().await;
        assert_eq!(anonymous.status, StatusCode::OK);
        assert_eq!(
            anonymous.json["can"],
            json!({ "edit": false, "set_state": false, "triage": false, "comment": false })
        );
        assert_eq!(
            app.get("/repos/alice/kibotos/issues").send().await.json["open"],
            1
        );
        let reply = app
            .post("/repos/alice/kibotos/issues")
            .cookie(&dave)
            .json(json!({ "title": "x", "labels": [1] }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }

    #[sqlx::test]
    async fn invalid_input_names_the_field(db: PgPool) {
        let Team {
            app,
            alice,
            bob,
            dave,
            ..
        } = team(db, "private").await;
        app.repo(&alice, "other", "private").await;
        let theirs = app
            .post("/repos/alice/other/labels")
            .cookie(&alice)
            .json(json!({ "name": "bug", "color": "#000000" }))
            .send()
            .await
            .json["id"]
            .as_i64()
            .unwrap();
        let ids: Vec<i64> = {
            let mut ids = Vec::new();
            for n in 0..21 {
                ids.push(label(&app, &alice, &format!("l{n}")).await);
            }
            ids
        };
        let eleven: Vec<String> = (0..11).map(|n| format!("u{n}")).collect();
        open(&app, &bob, json!({ "title": "One" })).await;
        for (body, field) in [
            (json!({ "title": "" }), "title"),
            (json!({ "title": "  " }), "title"),
            (json!({ "title": "x".repeat(256) }), "title"),
            (json!({ "title": "a\0b" }), "title"),
            (json!({ "title": "t", "body": "x".repeat(65_537) }), "body"),
            (json!({ "title": "t", "labels": [theirs] }), "labels"),
            (json!({ "title": "t", "labels": ids }), "labels"),
            (json!({ "title": "t", "assignees": ["dave"] }), "assignees"),
            (
                json!({ "title": "t", "assignees": ["nobody"] }),
                "assignees",
            ),
            (json!({ "title": "t", "assignees": ["a\0"] }), "assignees"),
            (json!({ "title": "t", "assignees": eleven }), "assignees"),
            (json!({ "title": "t", "milestone": 999_999 }), "milestone"),
        ] {
            let reply = app
                .post("/repos/alice/kibotos/issues")
                .cookie(&bob)
                .json(body.clone())
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
                "{body}"
            );
            let reply = app
                .patch("/repos/alice/kibotos/issues/1")
                .cookie(&bob)
                .json(body.clone())
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field),
                "PATCH {body}"
            );
        }
        let list = app
            .get("/repos/alice/kibotos/issues")
            .cookie(&bob)
            .send()
            .await;
        assert_eq!(list.json["open"], 1, "refused creates leave no issue");
        assert_eq!(
            app.post("/repos/alice/kibotos/issues")
                .cookie(&bob)
                .json(json!({ "title": "Two" }))
                .send()
                .await
                .json["number"],
            2,
            "refused creates use no number"
        );

        let long = format!("q={}", "x".repeat(201));
        for (query, field) in [
            ("state=bogus", "state"),
            ("page=0", "page"),
            (long.as_str(), "q"),
            ("author=a%00b", "author"),
        ] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/issues?{query}"))
                .cookie(&bob)
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field),
                "{query}"
            );
        }
        for (path, body, field) in [
            ("/issues/1/comments", json!({ "body": " " }), "body"),
            (
                "/issues/1/comments",
                json!({ "body": "x".repeat(65_537) }),
                "body",
            ),
            ("/markdown", json!({ "text": "" }), "text"),
        ] {
            let reply = app
                .post(&format!("/repos/alice/kibotos{path}"))
                .cookie(&bob)
                .json(body)
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field),
                "{path}"
            );
        }
        let reply = app
            .get("/repos/alice/kibotos/issues/1/timeline?page=0")
            .cookie(&bob)
            .send()
            .await;
        assert_eq!(reply.field(), "page");
        assert_eq!(dave.len(), 43);
    }

    #[sqlx::test]
    async fn untrusted_text_comes_back_inert(db: PgPool) {
        let Team { app, bob, .. } = team(db, "private").await;
        let xss =
            "x <script>alert(1)</script><img src=x onerror=alert(1)> [js](javascript:alert(1))";
        let reply = app
            .post("/repos/alice/kibotos/labels")
            .cookie(&bob)
            .json(json!({ "name": "<img src=x onerror=alert(1)>", "color": "#000000" }))
            .send()
            .await;
        assert_eq!(
            reply.json["name"], "<img src=x onerror=alert(1)>",
            "names are text, shown escaped"
        );
        let issue = open(&app, &bob, json!({ "title": xss, "body": xss })).await;
        assert_eq!(issue["title"], xss, "titles are text, shown escaped");
        let comment = app
            .post("/repos/alice/kibotos/issues/1/comments")
            .cookie(&bob)
            .json(json!({ "body": xss }))
            .send()
            .await;
        let preview = app
            .post("/repos/alice/kibotos/markdown")
            .cookie(&bob)
            .json(json!({ "text": xss }))
            .send()
            .await;
        for html in [&issue["html"], &comment.json["html"], &preview.json["html"]] {
            let html = html.as_str().unwrap();
            for banned in ["<script", "onerror", "href=\"javascript"] {
                assert!(!html.contains(banned), "{banned} in {html}");
            }
        }
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        for (call, body, field) in [
            (
                app.post("/repos/alice/kibotos/issues"),
                json!({ "title": "Crash", "description": "on start" }),
                "description",
            ),
            (
                app.patch("/repos/alice/kibotos/issues/1"),
                json!({ "status": "closed" }),
                "status",
            ),
            (
                app.post("/repos/alice/kibotos/issues/1/comments"),
                json!({ "text": "same here" }),
                "text",
            ),
            (
                app.patch("/repos/alice/kibotos/issues/1/comments/1"),
                json!({ "content": "edited" }),
                "content",
            ),
            (
                app.post("/repos/alice/kibotos/markdown"),
                json!({ "body": "# hi" }),
                "body",
            ),
        ] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
