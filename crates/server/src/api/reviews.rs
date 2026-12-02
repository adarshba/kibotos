use std::collections::{BTreeMap, HashMap};

use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Act, Action, PullState, ReviewState, Side, TaskState};
use kibotos_db::issues::{self, EventItem};
use kibotos_db::pulls::{self, Reviewer};
use kibotos_db::repos::{Reader, RepoAccess};
use kibotos_db::reviews::{self, Removal};
use kibotos_git::{LineKind, Patch, Rev, Sha};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use super::history::detached;
use super::issues::{CommentRequest, allow, can, discussion, owns};
use super::pulls::{MAX_BODY, refreshed, stored};
use super::{Json, Path, check_required};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};
use crate::render;

const MAX_TASK: usize = 1_000;
const MAX_PATH: usize = 4_096;
const MAX_COMMENTS: i64 = 1_000;

#[derive(Debug, Serialize, ToSchema)]
pub struct Anchor {
    path: String,
    side: Side,
    line: u32,
    /// The commit the line number refers to: the head for new, the merge base for old
    commit_sha: String,
    /// The line in the current diff, or null when the line changed since (outdated)
    #[schema(required = true)]
    position: Option<u32>,
    /// Highlighted HTML of the line and up to two lines above it
    excerpt: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Task {
    id: i64,
    #[schema(required = true)]
    comment_id: Option<i64>,
    #[schema(required = true)]
    author: Option<String>,
    /// Who wrote it on Bitbucket, when no kibotos user matched
    #[schema(required = true)]
    external_author: Option<String>,
    body: String,
    state: TaskState,
    #[schema(required = true)]
    resolved_by: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    resolved_at: Option<OffsetDateTime>,
    can_resolve: bool,
    can_delete: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PullComment {
    id: i64,
    #[schema(required = true)]
    author: Option<String>,
    /// Who wrote it on Bitbucket, when no kibotos user matched
    #[schema(required = true)]
    external_author: Option<String>,
    body: String,
    html: String,
    #[schema(required = true)]
    anchor: Option<Anchor>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    edited_at: Option<OffsetDateTime>,
    can_edit: bool,
    can_delete: bool,
    tasks: Vec<Task>,
    /// One level deep; replies carry no anchor and no replies
    #[schema(no_recursion)]
    replies: Vec<PullComment>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActivityItem {
    Comment(PullComment),
    Event(EventItem),
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Activity {
    items: Vec<ActivityItem>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AnchorRequest {
    path: String,
    side: Side,
    #[schema(minimum = 1)]
    line: u32,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PullCommentRequest {
    body: String,
    /// Id of a top-level comment of this pull request to reply to
    #[serde(default)]
    parent: Option<i64>,
    /// A line of the current diff; top-level comments only
    #[serde(default)]
    anchor: Option<AnchorRequest>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskRequest {
    body: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskUpdateRequest {
    /// The task's author only
    #[serde(default)]
    body: Option<String>,
    /// The task's author, the pull request's author, or developer and above
    #[serde(default)]
    state: Option<TaskState>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewRequest {
    state: ReviewState,
}

struct Viewer<'a> {
    auth: Option<&'a Auth>,
    access: &'a RepoAccess,
    pull_author: Option<i64>,
    open: bool,
}

impl Viewer<'_> {
    fn task(&self, task: reviews::Task) -> Task {
        let own = owns(self.auth, task.author_id);
        let own_pull = owns(self.auth, self.pull_author);
        Task {
            can_resolve: self.open && can(self.auth, self.access, own || own_pull, Act::SetState),
            can_delete: self.open && can(self.auth, self.access, own, Act::DeleteComment),
            id: task.id,
            comment_id: task.comment_id,
            author: task.author,
            external_author: task.external_author,
            body: task.body,
            state: task.state,
            resolved_by: task.resolved_by,
            resolved_at: task.resolved_at,
        }
    }
}

fn open(state: PullState) -> Result<(), AppError> {
    if state == PullState::Open {
        return Ok(());
    }
    Err(AppError::Conflict {
        code: "not_open",
        message: "the pull request is not open".to_owned(),
    })
}

fn sha(text: &str) -> Result<Sha, AppError> {
    Sha::parse(text).ok_or_else(|| AppError::internal(format!("stored sha {text:?} is not hex")))
}

async fn place(
    state: &AppState,
    access: &RepoAccess,
    pull: &pulls::Pull,
    comments: &[reviews::Comment],
) -> Result<HashMap<i64, Anchor>, AppError> {
    let mut groups: BTreeMap<(String, Side, String), Vec<(i64, u32)>> = BTreeMap::new();
    for comment in comments {
        if let Some(anchor) = comment.anchor() {
            groups
                .entry((
                    anchor.path.to_owned(),
                    anchor.side,
                    anchor.commit_sha.to_owned(),
                ))
                .or_default()
                .push((comment.id, anchor.line));
        }
    }
    if groups.is_empty() {
        return Ok(HashMap::new());
    }
    let (head, merge_base) = (pull.head_sha.clone(), pull.merge_base_sha.clone());
    let (store, repo) = (state.repos.clone(), access.repo.clone());
    detached(state, async move {
        let mut placed = HashMap::new();
        for ((path, side, commit), lines) in groups {
            let current = match side {
                Side::New => Some(head.as_str()),
                Side::Old => merge_base.as_deref(),
            };
            let numbers: Vec<u32> = lines.iter().map(|(_, line)| *line).collect();
            let mut found = store
                .place(
                    &repo.owner,
                    &repo.name,
                    &path,
                    &sha(&commit)?,
                    &sha(current.unwrap_or(&commit))?,
                    &numbers,
                )
                .await?;
            if current.is_none() {
                for spot in &mut found {
                    spot.line = None;
                }
            }
            let excerpts: Vec<Vec<String>> = {
                let path = path.clone();
                let texts: Vec<Vec<String>> =
                    found.iter().map(|spot| spot.excerpt.clone()).collect();
                tokio::task::spawn_blocking(move || {
                    texts
                        .iter()
                        .map(|lines| {
                            let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
                            render::lines(&path, &lines)
                        })
                        .collect()
                })
                .await?
            };
            for (((id, line), spot), excerpt) in lines.into_iter().zip(found).zip(excerpts) {
                placed.insert(
                    id,
                    Anchor {
                        path: path.clone(),
                        side,
                        line,
                        commit_sha: commit.clone(),
                        position: spot.line,
                        excerpt,
                    },
                );
            }
        }
        Ok(placed)
    })
    .await
}

async fn threads(
    state: &AppState,
    viewer: &Viewer<'_>,
    pull: &pulls::Pull,
    comments: Vec<reviews::Comment>,
    tasks: Vec<reviews::Task>,
) -> Result<Vec<PullComment>, AppError> {
    let mut anchors = place(state, viewer.access, pull, &comments).await?;
    let bodies: Vec<String> = comments
        .iter()
        .map(|comment| comment.body.clone())
        .collect();
    let html = discussion(state, &viewer.access.repo, bodies).await?;
    let mut by_comment: HashMap<i64, Vec<Task>> = HashMap::new();
    for task in tasks {
        if let Some(comment) = task.comment_id {
            by_comment
                .entry(comment)
                .or_default()
                .push(viewer.task(task));
        }
    }
    let mut tops: Vec<PullComment> = Vec::new();
    let mut replies: Vec<(i64, PullComment)> = Vec::new();
    for (comment, html) in comments.into_iter().zip(html) {
        let own = owns(viewer.auth, comment.author_id);
        let tasks = by_comment.remove(&comment.id).unwrap_or_default();
        let item = PullComment {
            id: comment.id,
            anchor: anchors.remove(&comment.id),
            can_edit: can(viewer.auth, viewer.access, own, Act::EditComment),
            can_delete: tasks.is_empty()
                && can(viewer.auth, viewer.access, own, Act::DeleteComment),
            tasks,
            author: comment.author,
            external_author: comment.external_author,
            body: comment.body,
            html,
            created_at: comment.created_at,
            edited_at: comment.edited_at,
            replies: Vec::new(),
        };
        match comment.parent_id {
            Some(parent) => replies.push((parent, item)),
            None => tops.push(item),
        }
    }
    for (parent, reply) in replies {
        match tops.iter_mut().find(|top| top.id == parent) {
            Some(top) => {
                top.can_delete = false;
                top.replies.push(reply);
            }
            None => tops.push(reply),
        }
    }
    Ok(tops)
}

async fn thread(
    state: &AppState,
    viewer: &Viewer<'_>,
    pull: &pulls::Pull,
    id: i64,
) -> Result<PullComment, AppError> {
    let comments = reviews::comments(&state.db, pull.summary.id).await?;
    let tasks = reviews::tasks(&state.db, pull.summary.id).await?;
    for top in threads(state, viewer, pull, comments, tasks).await? {
        if top.id == id {
            return Ok(top);
        }
        if let Some(reply) = top.replies.into_iter().find(|reply| reply.id == id) {
            return Ok(reply);
        }
    }
    Err(AppError::NotFound)
}

async fn in_diff(
    state: &AppState,
    access: &RepoAccess,
    pull: &pulls::Pull,
    anchor: &AnchorRequest,
) -> Result<bool, AppError> {
    let from = match pull.merge_base_sha.as_deref() {
        Some(base) => Some(
            Rev::parse(base).ok_or_else(|| AppError::internal("stored merge base is not hex"))?,
        ),
        None => None,
    };
    let to =
        Rev::parse(&pull.head_sha).ok_or_else(|| AppError::internal("stored head is not hex"))?;
    let (store, repo) = (state.repos.clone(), access.repo.clone());
    let diff = detached(state, async move {
        Ok(store
            .diff(&repo.owner, &repo.name, from.as_ref(), &to)
            .await?)
    })
    .await?;
    let file = diff.files.iter().find(|file| match anchor.side {
        Side::New => file.path == anchor.path,
        Side::Old => file.old_path.as_deref().unwrap_or(&file.path) == anchor.path,
    });
    let Some(Patch::Text(hunks)) = file.map(|file| &file.patch) else {
        return Ok(false);
    };
    Ok(hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .any(|line| match anchor.side {
            Side::New => line.new == Some(anchor.line) && line.kind != LineKind::Removed,
            Side::Old => line.old == Some(anchor.line) && line.kind != LineKind::Added,
        }))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/pulls/{number}/activity",
    tag = "pulls",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "Top-level comments with their replies and tasks, and events, oldest first; inline comments carry their anchor placed on the current diff", body = Activity),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
    )
)]
pub async fn activity(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, number)): Path<(String, String, i64)>,
) -> Result<Json<Activity>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let pull = refreshed(&state, &access.repo, number).await?;
    let id = pull.summary.id;
    let comments = reviews::comments(&state.db, id).await?;
    let tasks = reviews::tasks(&state.db, id).await?;
    let events = pulls::events(&state.db, access.repo.id, id).await?;
    let viewer = Viewer {
        auth: auth.as_ref(),
        access: &access,
        pull_author: pull.summary.author_id,
        open: pull.summary.state == PullState::Open,
    };
    let mut items: Vec<ActivityItem> = threads(&state, &viewer, &pull, comments, tasks)
        .await?
        .into_iter()
        .map(ActivityItem::Comment)
        .chain(events.into_iter().map(ActivityItem::Event))
        .collect();
    items.sort_by_key(|item| match item {
        ActivityItem::Comment(comment) => (comment.created_at, 0, comment.id),
        ActivityItem::Event(event) => (event.created_at, 1, event.id),
    });
    Ok(Json(Activity { items }))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pulls/{number}/comments",
    operation_id = "create_pull_comment",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    request_body = PullCommentRequest,
    responses(
        (status = 201, description = "The new comment; #N in it adds a referenced event", body = PullComment),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
        (status = 422, description = "invalid body; anchor: the line is not in the current diff, or given with a parent; parent: not a top-level comment of this pull request; comments: the pull request has 1,000", body = ErrorBody),
    )
)]
pub async fn comment(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Json(request): Json<PullCommentRequest>,
) -> Result<(StatusCode, Json<PullComment>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let pull = stored(&state, &access.repo, number).await?;
    allow(&auth, &access, false, Act::Comment)?;
    check_required("body", &request.body, MAX_BODY)?;
    if let Some(parent) = request.parent {
        if request.anchor.is_some() {
            return Err(AppError::invalid("anchor", "replies take no anchor"));
        }
        let top = reviews::comment(&state.db, pull.summary.id, parent).await?;
        if top.is_none_or(|top| top.parent_id.is_some()) {
            return Err(AppError::invalid(
                "parent",
                "parent must be a top-level comment of this pull request",
            ));
        }
    }
    let (pull, commit_sha) = match &request.anchor {
        None => (pull, None),
        Some(anchor) => {
            check_required("anchor", &anchor.path, MAX_PATH)?;
            let pull = refreshed(&state, &access.repo, number).await?;
            let commit = match anchor.side {
                Side::New => Some(pull.head_sha.clone()),
                Side::Old => pull.merge_base_sha.clone(),
            };
            if commit.is_none()
                || anchor.line == 0
                || !in_diff(&state, &access, &pull, anchor).await?
            {
                return Err(AppError::invalid(
                    "anchor",
                    format!("line {} of {} is not in the diff", anchor.line, anchor.path),
                ));
            }
            (pull, commit)
        }
    };
    let anchor = request
        .anchor
        .as_ref()
        .zip(commit_sha.as_deref())
        .map(|(anchor, commit_sha)| reviews::Anchor {
            path: &anchor.path,
            side: anchor.side,
            line: anchor.line,
            commit_sha,
        });
    let mut tx = state.db.begin().await?;
    pulls::lock(&mut tx, access.repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    if reviews::count_comments(&mut tx, pull.summary.id).await? >= MAX_COMMENTS {
        return Err(AppError::invalid(
            "comments",
            format!("a pull request takes at most {MAX_COMMENTS} comments"),
        ));
    }
    let comment = reviews::add_comment(
        &mut tx,
        pull.summary.id,
        auth.user.id,
        &request.body,
        request.parent,
        anchor.as_ref(),
    )
    .await?;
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
        pull = number,
        comment = comment.id,
        by = auth.user.id,
        inline = anchor.is_some(),
        "pull request comment added"
    );
    let viewer = Viewer {
        auth: Some(&auth),
        access: &access,
        pull_author: pull.summary.author_id,
        open: pull.summary.state == PullState::Open,
    };
    let mut created = threads(&state, &viewer, &pull, vec![comment], Vec::new()).await?;
    Ok((StatusCode::CREATED, Json(created.remove(0))))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/pulls/{number}/comments/{id}",
    operation_id = "update_pull_comment",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
        ("id" = i64, Path, description = "Comment id"),
    ),
    request_body = CommentRequest,
    responses(
        (status = 200, description = "The edited comment with its replies and tasks; edited_at is set once the body changes", body = PullComment),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not your comment, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the pull request, or a comment of it", body = ErrorBody),
        (status = 422, description = "invalid body", body = ErrorBody),
    )
)]
pub async fn edit_comment(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number, id)): Path<(String, String, i64, i64)>,
    Json(request): Json<CommentRequest>,
) -> Result<Json<PullComment>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let pull = stored(&state, &access.repo, number).await?;
    let found = reviews::comment(&state.db, pull.summary.id, id)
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
    let comment = reviews::edit_comment(&mut tx, pull.summary.id, id, &request.body)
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
    let viewer = Viewer {
        auth: Some(&auth),
        access: &access,
        pull_author: pull.summary.author_id,
        open: pull.summary.state == PullState::Open,
    };
    Ok(Json(thread(&state, &viewer, &pull, id).await?))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/pulls/{number}/comments/{id}",
    operation_id = "delete_pull_comment",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
        ("id" = i64, Path, description = "Comment id"),
    ),
    responses(
        (status = 204, description = "Comment deleted"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: someone else's comment below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the pull request, or a comment of it", body = ErrorBody),
        (status = 409, description = "comment_in_use: the comment has replies or tasks", body = ErrorBody),
    )
)]
pub async fn delete_comment(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number, id)): Path<(String, String, i64, i64)>,
) -> Result<StatusCode, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let pull = stored(&state, &access.repo, number).await?;
    let found = reviews::comment(&state.db, pull.summary.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        owns(Some(&auth), found.author_id),
        Act::DeleteComment,
    )?;
    let mut tx = state.db.begin().await?;
    match reviews::delete_comment(&mut tx, pull.summary.id, id).await? {
        Removal::Missing => return Err(AppError::NotFound),
        Removal::InUse => {
            return Err(AppError::Conflict {
                code: "comment_in_use",
                message: "a comment with replies or tasks cannot be deleted".to_owned(),
            });
        }
        Removal::Deleted => {}
    }
    tx.commit().await?;
    tracing::info!(
        repo = access.repo.id,
        pull = number,
        comment = id,
        by = auth.user.id,
        "pull request comment deleted"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pulls/{number}/comments/{id}/tasks",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
        ("id" = i64, Path, description = "Comment id"),
    ),
    request_body = TaskRequest,
    responses(
        (status = 201, description = "An open task on the comment", body = Task),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the pull request, or a comment of it", body = ErrorBody),
        (status = 409, description = "not_open: the pull request is merged or declined", body = ErrorBody),
        (status = 422, description = "invalid body (1 to 1,000 characters)", body = ErrorBody),
    )
)]
pub async fn create_task(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number, id)): Path<(String, String, i64, i64)>,
    Json(request): Json<TaskRequest>,
) -> Result<(StatusCode, Json<Task>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let pull = stored(&state, &access.repo, number).await?;
    reviews::comment(&state.db, pull.summary.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(&auth, &access, false, Act::Comment)?;
    check_required("body", &request.body, MAX_TASK)?;
    let mut tx = state.db.begin().await?;
    let current = pulls::lock(&mut tx, access.repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    open(current.state)?;
    let task = reviews::add_task(&mut tx, current.id, id, auth.user.id, &request.body).await?;
    tx.commit().await?;
    tracing::info!(
        repo = access.repo.id,
        pull = number,
        task = task.id,
        by = auth.user.id,
        "task added"
    );
    let viewer = Viewer {
        auth: Some(&auth),
        access: &access,
        pull_author: current.author_id,
        open: true,
    };
    Ok((StatusCode::CREATED, Json(viewer.task(task))))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/pulls/{number}/tasks/{id}",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
        ("id" = i64, Path, description = "Task id"),
    ),
    request_body = TaskUpdateRequest,
    responses(
        (status = 200, description = "The task; resolving records who and when, reopening clears both", body = Task),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: body of someone else's task, state of a task that is neither yours nor on your pull request below developer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the pull request, or a task of it", body = ErrorBody),
        (status = 409, description = "not_open: the pull request is merged or declined", body = ErrorBody),
        (status = 422, description = "invalid body", body = ErrorBody),
    )
)]
pub async fn update_task(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number, id)): Path<(String, String, i64, i64)>,
    Json(request): Json<TaskUpdateRequest>,
) -> Result<Json<Task>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let mut tx = state.db.begin().await?;
    let current = pulls::lock(&mut tx, access.repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    let found = reviews::task(&mut tx, current.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let own = owns(Some(&auth), found.author_id);
    auth.require(Action::Write)?;
    if request.body.is_some() {
        allow(&auth, &access, own, Act::EditComment)?;
    }
    if request.state.is_some() {
        let own_pull = owns(Some(&auth), current.author_id);
        allow(&auth, &access, own || own_pull, Act::SetState)?;
    }
    open(current.state)?;
    if let Some(body) = &request.body {
        check_required("body", body, MAX_TASK)?;
    }
    let task = reviews::update_task(
        &mut tx,
        current.id,
        id,
        auth.user.id,
        request.body.as_deref(),
        request.state,
    )
    .await?
    .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    tracing::info!(
        repo = access.repo.id,
        pull = number,
        task = id,
        by = auth.user.id,
        state = task.state.as_str(),
        "task updated"
    );
    let viewer = Viewer {
        auth: Some(&auth),
        access: &access,
        pull_author: current.author_id,
        open: true,
    };
    Ok(Json(viewer.task(task)))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/pulls/{number}/tasks/{id}",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
        ("id" = i64, Path, description = "Task id"),
    ),
    responses(
        (status = 204, description = "Task deleted"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: someone else's task below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository, the pull request, or a task of it", body = ErrorBody),
        (status = 409, description = "not_open: the pull request is merged or declined", body = ErrorBody),
    )
)]
pub async fn delete_task(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number, id)): Path<(String, String, i64, i64)>,
) -> Result<StatusCode, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let mut tx = state.db.begin().await?;
    let current = pulls::lock(&mut tx, access.repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    let found = reviews::task(&mut tx, current.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        owns(Some(&auth), found.author_id),
        Act::DeleteComment,
    )?;
    open(current.state)?;
    if !reviews::delete_task(&mut tx, current.id, id).await? {
        return Err(AppError::NotFound);
    }
    tx.commit().await?;
    tracing::info!(
        repo = access.repo.id,
        pull = number,
        task = id,
        by = auth.user.id,
        "task deleted"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/repos/{owner}/{name}/pulls/{number}/review",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    request_body = ReviewRequest,
    responses(
        (status = 200, description = "Your review of the current head; you become a reviewer if you were not one. A change of state adds an approved, needs_work or unapproved event", body = Reviewer),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: you are the author, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
        (status = 409, description = "not_open", body = ErrorBody),
    )
)]
pub async fn review(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Json(request): Json<ReviewRequest>,
) -> Result<Json<Reviewer>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let mut tx = state.db.begin().await?;
    let current = pulls::lock(&mut tx, access.repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        current.author_id == Some(auth.user.id),
        Act::Review,
    )?;
    open(current.state)?;
    let reviewer = reviews::review(
        &mut tx,
        access.repo.id,
        current.id,
        &Reader {
            id: auth.user.id,
            username: auth.user.username.clone(),
        },
        request.state,
        &current.head_sha,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        repo = access.repo.id,
        pull = number,
        by = auth.user.id,
        state = request.state.as_str(),
        "pull request reviewed"
    );
    Ok(Json(reviewer))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::pulls::tests::{PULLS, Team, events, feature, show, team};
    use super::super::testing::{Reply, unknown};

    fn refused(reply: &Reply, status: StatusCode, code: &str) {
        assert_eq!((reply.status, reply.code()), (status, code), "{reply:?}");
    }

    fn invalid(reply: &Reply, field: &str) {
        assert_eq!(
            (reply.status, reply.code(), reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
            "{reply:?}"
        );
    }

    async fn comment(team: &Team, cookie: &str, body: Value) -> Reply {
        team.app
            .post(&format!("{PULLS}/1/comments"))
            .cookie(cookie)
            .json(body)
            .send()
            .await
    }

    async fn created(team: &Team, cookie: &str, body: Value) -> Value {
        let reply = comment(team, cookie, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json
    }

    async fn task(team: &Team, cookie: &str, comment: i64, body: &str) -> Reply {
        team.app
            .post(&format!("{PULLS}/1/comments/{comment}/tasks"))
            .cookie(cookie)
            .json(json!({ "body": body }))
            .send()
            .await
    }

    async fn activity(team: &Team, cookie: &str) -> Vec<Value> {
        let reply = team
            .app
            .get(&format!("{PULLS}/1/activity"))
            .cookie(cookie)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        reply.json["items"].as_array().unwrap().clone()
    }

    #[sqlx::test]
    async fn inline_comments_anchor_to_the_diff_and_go_outdated(db: PgPool) {
        let team = team(db, "private").await;
        feature(&team).await;
        let inline = created(
            &team,
            &team.bob,
            json!({ "body": "Why spell it?", "anchor": { "path": "src.txt", "side": "new", "line": 3 } }),
        )
        .await;
        let anchor = &inline["anchor"];
        assert_eq!(
            (anchor["path"].as_str(), anchor["side"].as_str()),
            (Some("src.txt"), Some("new"))
        );
        assert_eq!(
            (anchor["line"].as_u64(), anchor["position"].as_u64()),
            (Some(3), Some(3))
        );
        assert_eq!(anchor["excerpt"].as_array().unwrap().len(), 3);
        assert!(anchor["excerpt"][2].as_str().unwrap().contains("three"));
        assert_eq!(inline["html"], "<p>Why spell it?</p>\n");
        assert_eq!(
            (inline["can_edit"].as_bool(), inline["can_delete"].as_bool()),
            (Some(true), Some(true))
        );
        let old_side = created(
            &team,
            &team.bob,
            json!({ "body": "was 3", "anchor": { "path": "src.txt", "side": "old", "line": 3 } }),
        )
        .await;
        assert_eq!(old_side["anchor"]["position"], 3);
        let reply = created(
            &team,
            &team.alice,
            json!({ "body": "It reads better", "parent": inline["id"] }),
        )
        .await;
        assert_eq!(
            (reply["anchor"].clone(), reply["replies"].clone()),
            (Value::Null, json!([]))
        );

        for (body, field) in [
            (
                json!({ "body": "x", "anchor": { "path": "src.txt", "side": "new", "line": 7 } }),
                "anchor",
            ),
            (
                json!({ "body": "x", "anchor": { "path": "nope.txt", "side": "new", "line": 1 } }),
                "anchor",
            ),
            (
                json!({ "body": "x", "anchor": { "path": "src.txt", "side": "new", "line": 0 } }),
                "anchor",
            ),
            (
                json!({ "body": "x", "anchor": { "path": "", "side": "new", "line": 3 } }),
                "anchor",
            ),
            (
                json!({ "body": "x", "parent": inline["id"], "anchor": { "path": "src.txt", "side": "new", "line": 3 } }),
                "anchor",
            ),
            (json!({ "body": "x", "parent": reply["id"] }), "parent"),
            (json!({ "body": "x", "parent": 9999 }), "parent"),
            (json!({ "body": " " }), "body"),
        ] {
            invalid(&comment(&team, &team.bob, body).await, field);
        }

        team.app.commit(
            "alice",
            "kibotos",
            "feature",
            &[("src.txt", b"0\n1\n2\n3!\n4\n5\n6\n7\n8\n")],
        );
        let items = activity(&team, &team.carol).await;
        let comments: Vec<&Value> = items
            .iter()
            .filter(|item| item["kind"] == "comment")
            .collect();
        assert_eq!(comments.len(), 2, "the reply nests under its parent");
        assert_eq!(
            comments[0]["anchor"]["position"],
            Value::Null,
            "the line changed: outdated"
        );
        assert_eq!(comments[0]["replies"][0]["body"], "It reads better");
        assert_eq!(
            comments[1]["anchor"]["position"], 3,
            "the merge base did not move"
        );
        assert_eq!(items.last().unwrap()["event"]["kind"], "updated");
    }

    #[sqlx::test]
    async fn comment_permissions_and_limits(db: PgPool) {
        let team = team(db, "private").await;
        feature(&team).await;
        let app = &team.app;
        refused(
            &comment(&team, &team.dave, json!({ "body": "hi" })).await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.post(&format!("{PULLS}/1/comments"))
                .json(json!({ "body": "hi" }))
                .send()
                .await,
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
        );
        let token = app.token(&team.carol, &["repo:read"]).await;
        refused(
            &app.post(&format!("{PULLS}/1/comments"))
                .bearer(&token)
                .json(json!({ "body": "hi" }))
                .send()
                .await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        refused(
            &app.post(&format!("{PULLS}/5/comments"))
                .cookie(&team.carol)
                .json(json!({ "body": "hi" }))
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        let by_carol = created(&team, &team.carol, json!({ "body": "see #1" })).await;
        let id = by_carol["id"].as_i64().unwrap();
        let edit = |cookie: &str, body: &str| {
            let (cookie, body) = (cookie.to_owned(), body.to_owned());
            async move {
                app.patch(&format!("{PULLS}/1/comments/{id}"))
                    .cookie(&cookie)
                    .json(json!({ "body": body }))
                    .send()
                    .await
            }
        };
        refused(
            &edit(&team.alice, "mine now").await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        invalid(&edit(&team.carol, "").await, "body");
        let edited = edit(&team.carol, "edited").await;
        assert_eq!(
            (edited.status, edited.json["body"].as_str()),
            (StatusCode::OK, Some("edited"))
        );
        assert!(edited.json["edited_at"].is_string());
        let delete = |cookie: &str, id: i64| {
            let cookie = cookie.to_owned();
            async move {
                app.delete(&format!("{PULLS}/1/comments/{id}"))
                    .cookie(&cookie)
                    .send()
                    .await
            }
        };
        refused(
            &delete(&team.bob, id).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        let tasked = created(&team, &team.bob, json!({ "body": "please" })).await["id"]
            .as_i64()
            .unwrap();
        assert_eq!(
            task(&team, &team.bob, tasked, "fix").await.status,
            StatusCode::CREATED
        );
        refused(
            &delete(&team.bob, tasked).await,
            StatusCode::CONFLICT,
            "comment_in_use",
        );
        let replied = created(&team, &team.carol, json!({ "body": "asked" })).await["id"]
            .as_i64()
            .unwrap();
        created(
            &team,
            &team.bob,
            json!({ "body": "answered", "parent": replied }),
        )
        .await;
        let offered: Vec<(Value, Value)> = activity(&team, &team.alice)
            .await
            .iter()
            .filter(|item| item["kind"] == "comment")
            .map(|item| (item["body"].clone(), item["can_delete"].clone()))
            .collect();
        assert_eq!(
            offered,
            [
                (json!("edited"), json!(true)),
                (json!("please"), json!(false)),
                (json!("asked"), json!(false)),
            ],
            "delete is offered only where the server accepts it"
        );
        assert_eq!(
            delete(&team.alice, id).await.status,
            StatusCode::NO_CONTENT,
            "maintainers delete any"
        );
        refused(
            &delete(&team.alice, id).await,
            StatusCode::NOT_FOUND,
            "not_found",
        );

        sqlx::query(
            "insert into pr_comments (pr_id, body) \
             select p.id, 'filler' from pull_requests p, generate_series(1, 999)",
        )
        .execute(&app.state.db)
        .await
        .unwrap();
        invalid(
            &comment(&team, &team.bob, json!({ "body": "one too many" })).await,
            "comments",
        );
    }

    #[sqlx::test]
    async fn tasks_are_resolved_by_their_author_the_pull_author_or_developers(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        feature(&team).await;
        let top = created(&team, &team.carol, json!({ "body": "needs tests" })).await["id"]
            .as_i64()
            .unwrap();
        let first = task(&team, &team.carol, top, "add a test").await;
        assert_eq!(first.status, StatusCode::CREATED, "{first:?}");
        assert_eq!(
            (
                first.json["state"].as_str(),
                first.json["can_resolve"].as_bool(),
                first.json["can_delete"].as_bool()
            ),
            (Some("open"), Some(true), Some(true))
        );
        let id = first.json["id"].as_i64().unwrap();
        invalid(
            &task(&team, &team.carol, top, &"x".repeat(1001)).await,
            "body",
        );
        refused(
            &task(&team, &team.carol, 999, "x").await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &task(&team, &team.dave, top, "x").await,
            StatusCode::NOT_FOUND,
            "not_found",
        );

        let patch = |cookie: &str, body: Value| {
            let cookie = cookie.to_owned();
            async move {
                app.patch(&format!("{PULLS}/1/tasks/{id}"))
                    .cookie(&cookie)
                    .json(body)
                    .send()
                    .await
            }
        };
        let resolved = patch(&team.alice, json!({ "state": "resolved" })).await;
        assert_eq!(resolved.status, StatusCode::OK, "{resolved:?}");
        assert_eq!(resolved.json["resolved_by"], "alice");
        assert!(resolved.json["resolved_at"].is_string());
        refused(
            &patch(&team.alice, json!({ "body": "rewritten" })).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        invalid(&patch(&team.carol, json!({ "body": "" })).await, "body");
        let reopened = patch(
            &team.carol,
            json!({ "state": "open", "body": "add two tests" }),
        )
        .await;
        assert_eq!(
            (
                reopened.json["state"].as_str(),
                reopened.json["body"].as_str(),
                reopened.json["resolved_by"].clone()
            ),
            (Some("open"), Some("add two tests"), Value::Null)
        );

        let other = app.signup("erin").await;
        app.put("/repos/alice/kibotos/collaborators/erin")
            .cookie(&team.alice)
            .json(json!({ "role": "reporter" }))
            .send()
            .await;
        refused(
            &patch(&other, json!({ "state": "resolved" })).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        assert_eq!(
            patch(&team.bob, json!({ "state": "resolved" }))
                .await
                .status,
            StatusCode::OK
        );
        refused(
            &app.patch(&format!("{PULLS}/1/tasks/999"))
                .cookie(&team.bob)
                .json(json!({}))
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        let pull = show(app, &team.alice, 1).await;
        assert_eq!(pull["tasks"], json!({ "open": 0, "resolved": 1 }));
        let thread = &activity(&team, &team.alice).await[0];
        assert_eq!(thread["tasks"][0]["body"], "add two tests");

        let delete = |cookie: &str| {
            let cookie = cookie.to_owned();
            async move {
                app.delete(&format!("{PULLS}/1/tasks/{id}"))
                    .cookie(&cookie)
                    .send()
                    .await
            }
        };
        refused(&delete(&team.bob).await, StatusCode::FORBIDDEN, "forbidden");
        assert_eq!(delete(&team.alice).await.status, StatusCode::NO_CONTENT);
        refused(
            &delete(&team.alice).await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
    }

    async fn edit_task(team: &Team, id: i64, body: Value) -> Reply {
        team.app
            .patch(&format!("{PULLS}/1/tasks/{id}"))
            .cookie(&team.bob)
            .json(body)
            .send()
            .await
    }

    async fn frozen(team: &Team, comment: i64, id: i64) {
        refused(
            &task(team, &team.bob, comment, "one more").await,
            StatusCode::CONFLICT,
            "not_open",
        );
        for body in [
            json!({ "state": "resolved" }),
            json!({ "body": "add two tests" }),
        ] {
            refused(
                &edit_task(team, id, body).await,
                StatusCode::CONFLICT,
                "not_open",
            );
        }
        refused(
            &team
                .app
                .delete(&format!("{PULLS}/1/tasks/{id}"))
                .cookie(&team.bob)
                .send()
                .await,
            StatusCode::CONFLICT,
            "not_open",
        );
        let thread = &activity(team, &team.bob).await[0];
        assert_eq!(thread["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(
            (
                thread["tasks"][0]["can_resolve"].as_bool(),
                thread["tasks"][0]["can_delete"].as_bool()
            ),
            (Some(false), Some(false))
        );
        created(
            team,
            &team.alice,
            json!({ "body": "noted", "parent": comment }),
        )
        .await;
    }

    #[sqlx::test]
    async fn closed_pull_requests_freeze_tasks_but_still_take_comments(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let pull = feature(&team).await;
        let top = created(&team, &team.bob, json!({ "body": "needs tests" })).await["id"]
            .as_i64()
            .unwrap();
        let id = task(&team, &team.bob, top, "add a test").await.json["id"]
            .as_i64()
            .unwrap();

        app.post(&format!("{PULLS}/1/decline"))
            .cookie(&team.alice)
            .send()
            .await;
        frozen(&team, top, id).await;

        app.post(&format!("{PULLS}/1/reopen"))
            .cookie(&team.alice)
            .send()
            .await;
        let resolved = edit_task(&team, id, json!({ "state": "resolved" })).await;
        assert_eq!(resolved.status, StatusCode::OK, "{resolved:?}");
        assert_eq!(resolved.json["can_delete"], true);
        let merged = app
            .post(&format!("{PULLS}/1/merge"))
            .cookie(&team.alice)
            .json(json!({ "strategy": "merge", "head": pull["head_sha"] }))
            .send()
            .await;
        assert_eq!(merged.status, StatusCode::OK, "{merged:?}");
        frozen(&team, top, id).await;
    }

    #[sqlx::test]
    async fn reviewers_approve_or_mark_needs_work_but_authors_cannot(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let pull = feature(&team).await;
        let review = |cookie: &str, state: &str| {
            let (cookie, state) = (cookie.to_owned(), state.to_owned());
            async move {
                app.put(&format!("{PULLS}/1/review"))
                    .cookie(&cookie)
                    .json(json!({ "state": state }))
                    .send()
                    .await
            }
        };
        refused(
            &review(&team.alice, "approved").await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        refused(
            &review(&team.dave, "approved").await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.put(&format!("{PULLS}/1/review"))
                .json(json!({ "state": "approved" }))
                .send()
                .await,
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
        );
        let needs_work = review(&team.carol, "needs_work").await;
        assert_eq!(needs_work.status, StatusCode::OK, "{needs_work:?}");
        assert_eq!(
            (
                needs_work.json["username"].as_str(),
                needs_work.json["state"].as_str()
            ),
            (Some("carol"), Some("needs_work"))
        );
        assert_eq!(needs_work.json["commit_sha"], pull["head_sha"]);
        assert_eq!(
            review(&team.bob, "approved").await.json["state"],
            "approved"
        );
        assert_eq!(review(&team.bob, "pending").await.json["state"], "pending");
        let kinds: Vec<Value> = events(app, &team.alice, 1)
            .await
            .into_iter()
            .map(|e| e["kind"].clone())
            .collect();
        assert_eq!(kinds, ["needs_work", "approved", "unapproved"]);
        let pull = show(app, &team.alice, 1).await;
        let reviewers: Vec<&str> = pull["reviewers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["username"].as_str().unwrap())
            .collect();
        assert_eq!(reviewers, ["bob", "carol"]);
        let bad = app
            .put(&format!("{PULLS}/1/review"))
            .cookie(&team.bob)
            .json(json!({ "state": "lgtm" }))
            .send()
            .await;
        assert_eq!(
            (bad.status, bad.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "state")
        );
        app.post(&format!("{PULLS}/1/decline"))
            .cookie(&team.alice)
            .send()
            .await;
        refused(
            &review(&team.bob, "approved").await,
            StatusCode::CONFLICT,
            "not_open",
        );
    }

    #[sqlx::test]
    async fn concurrent_comments_stop_at_the_cap(db: PgPool) {
        let team = team(db, "private").await;
        feature(&team).await;
        let app = &team.app;
        sqlx::query(
            "insert into pr_comments (pr_id, body) \
             select p.id, 'filler' from pull_requests p, generate_series(1, 990)",
        )
        .execute(&app.state.db)
        .await
        .unwrap();
        let racing = (0..40).map(|n| {
            let cookie = if n % 2 == 0 { &team.bob } else { &team.alice };
            comment(&team, cookie, json!({ "body": format!("racing {n}") }))
        });
        let replies = futures_util::future::join_all(racing).await;
        let created = replies
            .iter()
            .filter(|reply| reply.status == StatusCode::CREATED)
            .count();
        let (stored,): (i64,) = sqlx::query_as("select count(*) from pr_comments")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
        assert_eq!((created, stored), (10, 1_000));
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        for (call, body, field) in [
            (
                app.post("/repos/alice/kibotos/pulls/1/comments"),
                json!({ "body": "nit", "reply_to": 1 }),
                "reply_to",
            ),
            (
                app.post("/repos/alice/kibotos/pulls/1/comments"),
                json!({ "body": "nit", "anchor": { "path": "src.txt", "side": "new", "line": 3, "column": 1 } }),
                "anchor.column",
            ),
            (
                app.patch("/repos/alice/kibotos/pulls/1/comments/1"),
                json!({ "text": "edited" }),
                "text",
            ),
            (
                app.post("/repos/alice/kibotos/pulls/1/comments/1/tasks"),
                json!({ "title": "fix it" }),
                "title",
            ),
            (
                app.patch("/repos/alice/kibotos/pulls/1/tasks/1"),
                json!({ "resolved": true }),
                "resolved",
            ),
            (
                app.put("/repos/alice/kibotos/pulls/1/review"),
                json!({ "state": "approved", "comment": "lgtm" }),
                "comment",
            ),
        ] {
            unknown(&call.cookie(&team.alice).json(body).send().await, field);
        }
    }
}
