use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::ci::PipelineStatus;
use kibotos_core::{
    Act, Action, Check, Mergeability, Outcome, PullState, ReviewState, Strategy, checks, permits,
};
use kibotos_db::pipelines::Badge;
use kibotos_db::pulls::{self, Change, Filter, NewPull, PullPage, PullSummary, Snapshot};
use kibotos_db::repos::{Reader, Repo, RepoAccess};
use kibotos_db::{branch_permissions, default_reviewers, issues};
use kibotos_git::{CommitSummary, Rev, Sha};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::{IntoParams, ToSchema};

use super::history::{Diff, detached, number as page_number, present as present_diff};
use super::issues::{allow, can, discussion, owns};
use super::{Json, Page, Path, Query, check_len, check_required, users};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};
use crate::{pull, render};

const MAX_TITLE: usize = 255;
pub(super) const MAX_BODY: usize = 65_536;
const MAX_BRANCH: usize = 255;
const MAX_NAME: usize = 255;
const MAX_REVIEWERS: usize = 20;
const COMPARE_COMMITS: usize = 100;
const PAGE_COMMITS: usize = 50;

#[derive(Debug, Serialize, ToSchema)]
pub struct Compare {
    source: String,
    target: String,
    #[schema(required = true)]
    merge_base: Option<String>,
    ahead: usize,
    behind: usize,
    /// The newest 100 commits on the source that the target lacks
    commits: Vec<CommitSummary>,
    diff: Diff,
    /// Number of the open pull request from source to target, if any
    #[schema(required = true)]
    pull: Option<i64>,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MergeStatus {
    Clean,
    Conflicted,
    Unrelated,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MergeState {
    status: MergeStatus,
    /// The target is an ancestor of the head
    fast_forward: bool,
    /// At most 50 paths
    conflicts: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    Approvals,
    Tasks,
    NeedsWork,
    DefaultReviewers,
    Ci,
    ReadOnly,
    Conflicts,
    Draft,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MergeCheck {
    kind: CheckKind,
    passed: bool,
    /// Approvals given (all, or by default reviewers), open tasks or needs-work reviews; null for `ci`, `read_only`, conflicts and draft
    #[schema(required = true)]
    have: Option<u32>,
    /// Approvals needed, or 0 for tasks and needs work; null for `ci`, `read_only`, conflicts and draft
    #[schema(required = true)]
    need: Option<u32>,
    /// The default reviewers a `default_reviewers` check counts, never the author; empty for other checks
    reviewers: Vec<String>,
    /// For `ci`: the pipeline the status comes from, null when none ran on the head commit
    #[schema(required = true)]
    pipeline: Option<i64>,
    /// For `ci`: the newest pipeline on each ref at the head commit, combined; null otherwise
    #[schema(required = true)]
    status: Option<PipelineStatus>,
}

#[derive(Debug, Serialize, ToSchema)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the wire shape: one flag per action the pull request page offers"
)]
pub struct PullCan {
    edit: bool,
    review: bool,
    merge: bool,
    set_state: bool,
    comment: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Pull {
    #[serde(flatten)]
    summary: PullSummary,
    body: String,
    html: String,
    head_sha: String,
    /// The newest pipeline on each ref at the head commit, combined
    #[schema(required = true)]
    pipeline: Option<Badge>,
    #[schema(required = true)]
    merge_base: Option<String>,
    /// Commits on the head that the target lacked at the last snapshot
    ahead: i32,
    #[schema(required = true)]
    strategy: Option<Strategy>,
    #[schema(required = true)]
    merge_sha: Option<String>,
    #[schema(required = true)]
    merged_by: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    merged_at: Option<time::OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    closed_at: Option<time::OffsetDateTime>,
    /// Null only for a pull request closed before it was compared with its current target
    #[schema(required = true)]
    mergeability: Option<MergeState>,
    /// Empty unless the pull request is open
    checks: Vec<MergeCheck>,
    can: PullCan,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MergedPull {
    #[serde(flatten)]
    pull: Pull,
    /// Why the source branch was kept, when its deletion was asked for and refused
    #[schema(required = true)]
    note: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PullCommits {
    commits: Vec<CommitSummary>,
    more: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct CompareQuery {
    /// Source branch name
    source: Option<String>,
    /// Target branch name
    target: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PullFilter {
    /// open, merged, declined or all; open when absent
    state: Option<String>,
    /// Author username
    author: Option<String>,
    /// Reviewer username
    reviewer: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PullRequest {
    title: String,
    #[serde(default)]
    body: Option<String>,
    source: String,
    target: String,
    /// Usernames, at most 20; never the author
    #[serde(default)]
    reviewers: Option<Vec<String>>,
    #[serde(default)]
    draft: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PullUpdateRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    target: Option<String>,
    /// Replaces the reviewer set
    #[serde(default)]
    reviewers: Option<Vec<String>>,
    #[serde(default)]
    draft: Option<bool>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PullMergeRequest {
    strategy: Strategy,
    /// The head you reviewed; a different stored head is `head_moved`
    head: String,
    /// Commit message for merge and squash; ignored by `fast_forward`
    #[serde(default)]
    message: Option<String>,
    /// Delete the source branch after the merge, and retarget open pull requests into it to the target
    #[serde(default)]
    delete_source: bool,
}

impl From<Mergeability> for MergeState {
    fn from(mergeability: Mergeability) -> Self {
        match mergeability {
            Mergeability::Clean { fast_forward } => MergeState {
                status: MergeStatus::Clean,
                fast_forward,
                conflicts: Vec::new(),
            },
            Mergeability::Conflicted { paths } => MergeState {
                status: MergeStatus::Conflicted,
                fast_forward: false,
                conflicts: paths,
            },
            Mergeability::Unrelated => MergeState {
                status: MergeStatus::Unrelated,
                fast_forward: false,
                conflicts: Vec::new(),
            },
        }
    }
}

impl From<Outcome> for MergeCheck {
    fn from(outcome: Outcome) -> Self {
        let (mut pipeline, mut status) = (None, None);
        let (kind, have, need, reviewers) = match outcome.check {
            Check::Approvals { have, need } => (
                CheckKind::Approvals,
                Some(have),
                Some(need.into()),
                Vec::new(),
            ),
            Check::Tasks { open } => (CheckKind::Tasks, Some(open), Some(0), Vec::new()),
            Check::NeedsWork { count } => (CheckKind::NeedsWork, Some(count), Some(0), Vec::new()),
            Check::DefaultReviewers {
                have,
                need,
                reviewers,
            } => (
                CheckKind::DefaultReviewers,
                Some(have),
                Some(need),
                reviewers,
            ),
            Check::Ci {
                pipeline: id,
                status: found,
            } => {
                (pipeline, status) = (id, found);
                (CheckKind::Ci, None, None, Vec::new())
            }
            Check::ReadOnly => (CheckKind::ReadOnly, None, None, Vec::new()),
            Check::Conflicts => (CheckKind::Conflicts, None, None, Vec::new()),
            Check::Draft => (CheckKind::Draft, None, None, Vec::new()),
        };
        MergeCheck {
            kind,
            passed: outcome.passed,
            have,
            need,
            reviewers,
            pipeline,
            status,
        }
    }
}

pub(super) async fn refreshed(
    state: &AppState,
    repo: &Repo,
    number: i64,
) -> Result<pulls::Pull, AppError> {
    let (db, store, slots, repo) = (
        state.db.clone(),
        state.repos.clone(),
        state.history_slots.clone(),
        repo.clone(),
    );
    tokio::spawn(async move { pull::refresh(&db, &store, &slots, &repo, number, None).await })
        .await?
}

pub(super) async fn stored(
    state: &AppState,
    repo: &Repo,
    number: i64,
) -> Result<pulls::Pull, AppError> {
    pulls::find(&state.db, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)
}

async fn present(
    state: &AppState,
    access: &RepoAccess,
    auth: Option<&Auth>,
    pull: pulls::Pull,
) -> Result<Pull, AppError> {
    let html = discussion(state, &access.repo, vec![pull.body.clone()])
        .await?
        .remove(0);
    let own = owns(auth, pull.summary.author_id);
    let open = pull.summary.state == PullState::Open;
    let mut conn = state.db.acquire().await?;
    let pipeline = pull::head_pipeline(&mut conn, access.repo.id, &pull.head_sha).await?;
    let checks = if open {
        let viewer = auth.map(|auth| auth.user.id);
        let rules = branch_permissions::rules(&mut conn, access.repo.id, viewer).await?;
        let conditions = default_reviewers::conditions(&mut conn, access.repo.id).await?;
        let ci = pipeline.map(|badge| (badge.id, badge.status));
        pull::facts(&pull, &rules, &conditions, ci).map_or_else(Vec::new, |facts| {
            checks(&access.rules, &facts)
                .into_iter()
                .map(MergeCheck::from)
                .collect()
        })
    } else {
        Vec::new()
    };
    Ok(Pull {
        html,
        can: PullCan {
            edit: open && can(auth, access, own, Act::Edit),
            review: open && can(auth, access, own, Act::Review),
            merge: open && can(auth, access, own, Act::Merge),
            set_state: pull.summary.state != PullState::Merged
                && can(auth, access, own, Act::SetState),
            comment: can(auth, access, own, Act::Comment),
        },
        mergeability: pull.mergeability().map(MergeState::from),
        strategy: pull.strategy(),
        checks,
        summary: pull.summary,
        body: pull.body,
        head_sha: pull.head_sha,
        pipeline,
        merge_base: pull.merge_base_sha,
        ahead: pull.ahead,
        merge_sha: pull.merge_sha,
        merged_by: pull.merged_by,
        merged_at: pull.merged_at,
        closed_at: pull.closed_at,
    })
}

fn branch(field: &'static str, value: &str) -> Result<(), AppError> {
    check_required(field, value, MAX_BRANCH)?;
    if Rev::parse(value).is_none() {
        return Err(AppError::invalid(
            field,
            format!("{field} must be a branch name"),
        ));
    }
    Ok(())
}

fn sha(text: &str) -> Result<Sha, AppError> {
    Sha::parse(text).ok_or_else(|| AppError::internal(format!("stored sha {text:?} is not hex")))
}

fn rev(text: &str) -> Result<Rev, AppError> {
    Rev::parse(text).ok_or_else(|| AppError::internal(format!("stored sha {text:?} is not hex")))
}

async fn reviewers(
    conn: &mut PgConnection,
    repo_id: i64,
    author: Option<i64>,
    names: &[String],
    held: &[String],
) -> Result<Vec<Reader>, AppError> {
    let readers = users(conn, repo_id, "reviewers", names, held, MAX_REVIEWERS).await?;
    if let Some(reader) = readers.iter().find(|reader| Some(reader.id) == author) {
        return Err(AppError::invalid(
            "reviewers",
            format!("{} is the author and cannot review", reader.username),
        ));
    }
    Ok(readers)
}

fn conflict(code: &'static str, message: &str) -> AppError {
    AppError::Conflict {
        code,
        message: message.to_owned(),
    }
}

async fn compared(
    state: &AppState,
    repo: &Repo,
    source: &str,
    target: &str,
) -> Result<(Sha, kibotos_git::Snapshot), AppError> {
    let tips = state
        .repos
        .tips(&repo.owner, &repo.name, source, target)
        .await?;
    let missing =
        |field, branch: &str| AppError::invalid(field, format!("no branch named {branch}"));
    let head = tips.source.ok_or_else(|| missing("source", source))?;
    let base = tips.target.ok_or_else(|| missing("target", target))?;
    let (store, owner, name, tip) = (
        state.repos.clone(),
        repo.owner.clone(),
        repo.name.clone(),
        head.clone(),
    );
    let snapshot = detached(state, async move {
        Ok(store.snapshot(&owner, &name, &base, &tip).await?)
    })
    .await?;
    if snapshot.ahead == 0 {
        return Err(AppError::invalid(
            "source",
            format!("{source} has no commits that {target} lacks"),
        ));
    }
    Ok((head, snapshot))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/compare",
    tag = "pulls",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        CompareQuery,
    ),
    responses(
        (status = 200, description = "What merging source into target would bring: the merge base, ahead and behind counts, the newest 100 commits, the diff from the merge base to the source (the whole tree when unrelated), and the open pull request for the pair", body = Compare),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "unknown_ref: no branch by one of the names; not_found: the repository", body = ErrorBody),
        (status = 422, description = "invalid source or target: missing, not a branch name, or the same branch", body = ErrorBody),
    )
)]
pub async fn compare(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(query): Query<CompareQuery>,
) -> Result<Json<Compare>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let source = query.source.unwrap_or_default();
    let target = query.target.unwrap_or_default();
    branch("source", &source)?;
    branch("target", &target)?;
    if source == target {
        return Err(AppError::invalid(
            "target",
            "target must differ from source",
        ));
    }
    let repo = access.repo;
    let tips = state
        .repos
        .tips(&repo.owner, &repo.name, &source, &target)
        .await?;
    let (Some(head), Some(base)) = (tips.source, tips.target) else {
        return Err(AppError::UnknownRef);
    };
    let pull = pulls::open_for(&state.db, repo.id, &source, &target).await?;
    let store = state.repos.clone();
    let (owner, name) = (repo.owner.clone(), repo.name.clone());
    let (comparison, commits, diff) = detached(&state, async move {
        let (head_rev, base_rev) = (rev(head.as_str())?, rev(base.as_str())?);
        let comparison = store.compare(&owner, &name, &base_rev, &head_rev).await?;
        let commits = store
            .range(&owner, &name, &base, &head, 1, COMPARE_COMMITS)
            .await?;
        let from = comparison.merge_base.as_deref().map(rev).transpose()?;
        let diff = store.diff(&owner, &name, from.as_ref(), &head_rev).await?;
        let diff = tokio::task::spawn_blocking(move || present_diff(diff)).await?;
        Ok((comparison, commits.items, diff))
    })
    .await?;
    Ok(Json(Compare {
        source,
        target,
        merge_base: comparison.merge_base,
        ahead: comparison.divergence.ahead,
        behind: comparison.divergence.behind,
        commits,
        diff,
        pull,
    }))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/pulls",
    operation_id = "list_pulls",
    tag = "pulls",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        PullFilter,
        Page,
    ),
    responses(
        (status = 200, description = "Pull requests newest first, 50 a page; open, merged and declined count every filter but state, and an unknown name matches nothing", body = PullPage),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid state, page or a name", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(filter): Query<PullFilter>,
    Query(page): Query<Page>,
) -> Result<Json<PullPage>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let state_is = match filter.state.as_deref() {
        None => Some(PullState::Open),
        Some("all") => None,
        Some(text) => Some(text.parse().map_err(|_| {
            AppError::invalid("state", "state must be open, merged, declined or all")
        })?),
    };
    let page = page.number()?;
    for (field, value) in [("author", &filter.author), ("reviewer", &filter.reviewer)] {
        if let Some(value) = value {
            check_len(field, value, MAX_NAME)?;
        }
    }
    let found = pulls::list(
        &state.db,
        access.repo.id,
        Filter {
            state: state_is,
            author: filter.author.as_deref(),
            reviewer: filter.reviewer.as_deref(),
        },
        page,
    )
    .await?;
    Ok(Json(found))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pulls",
    operation_id = "create_pull",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = PullRequest,
    responses(
        (status = 201, description = "Pull request opened with the next number, shared with issues; refs/pull/N/head points at the source; #N in the body adds a referenced event", body = Pull),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 409, description = "pull_exists: an open pull request from this source to this target", body = ErrorBody),
        (status = 422, description = "invalid title, body, source (missing, or no commits ahead of target), target, or reviewers (the author, cannot read, over 20)", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<PullRequest>,
) -> Result<(StatusCode, Json<Pull>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    allow(&auth, &access, false, Act::Open)?;
    check_required("title", &request.title, MAX_TITLE)?;
    let body = request.body.unwrap_or_default();
    check_len("body", &body, MAX_BODY)?;
    branch("source", &request.source)?;
    branch("target", &request.target)?;
    if request.source == request.target {
        return Err(AppError::invalid(
            "target",
            "target must differ from source",
        ));
    }
    let repo = access.repo.clone();
    let mut tx = state.db.begin().await?;
    let mut reviewer_ids: Vec<i64> = reviewers(
        &mut tx,
        repo.id,
        Some(auth.user.id),
        &request.reviewers.unwrap_or_default(),
        &[],
    )
    .await?
    .into_iter()
    .map(|reader| reader.id)
    .collect();
    let defaults = pull::defaults(
        &mut tx,
        repo.id,
        &request.source,
        &request.target,
        Some(auth.user.id),
    )
    .await?;
    reviewer_ids.extend(defaults.into_iter().map(|reader| reader.id));
    reviewer_ids.sort_unstable();
    reviewer_ids.dedup();
    let (head, snapshot) = compared(&state, &repo, &request.source, &request.target).await?;
    let number = pulls::create(
        &mut tx,
        NewPull {
            repo_id: repo.id,
            author_id: auth.user.id,
            title: &request.title,
            body: &body,
            source: &request.source,
            target: &request.target,
            head_sha: head.as_str(),
            draft: request.draft.unwrap_or(false),
            reviewers: &reviewer_ids,
        },
    )
    .await?;
    let row = pulls::lock(&mut tx, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    pulls::save_snapshot(
        &mut tx,
        row.id,
        Snapshot {
            base_sha: snapshot.base.as_str(),
            merge_base_sha: snapshot.merge_base.as_ref().map(Sha::as_str),
            ahead: snapshot.ahead,
            mergeability: &snapshot.mergeability,
        },
    )
    .await?;
    state
        .repos
        .track(&repo.owner, &repo.name, number, None, &head)
        .await?;
    issues::reference(
        &mut tx,
        repo.id,
        auth.user.id,
        number,
        &render::scan(&body).numbers,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        pull = number,
        by = auth.user.id,
        "pull request opened"
    );
    crate::ci::enqueue_logged(
        &state.db,
        &state.repos,
        &repo,
        &pull::pull_target(&row, head.as_str(), Some(auth.user.id)),
    )
    .await;
    let pull = refreshed(&state, &repo, number).await?;
    let pull = present(&state, &access, Some(&auth), pull).await?;
    Ok((StatusCode::CREATED, Json(pull)))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/pulls/{number}",
    operation_id = "show_pull",
    tag = "pulls",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "The pull request, caught up with its branches, its merge checks and what you may do to it", body = Pull),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
    )
)]
pub async fn show(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, number)): Path<(String, String, i64)>,
) -> Result<Json<Pull>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let pull = refreshed(&state, &access.repo, number).await?;
    Ok(Json(present(&state, &access, auth.as_ref(), pull).await?))
}

async fn retarget(
    state: &AppState,
    repo: &Repo,
    source: &str,
    target: &str,
) -> Result<(), AppError> {
    branch("target", target)?;
    if target == source {
        return Err(AppError::invalid(
            "target",
            "target must differ from source",
        ));
    }
    let tips = state
        .repos
        .tips(&repo.owner, &repo.name, source, target)
        .await?;
    if tips.target.is_none() {
        return Err(AppError::invalid(
            "target",
            format!("no branch named {target}"),
        ));
    }
    Ok(())
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/pulls/{number}",
    operation_id = "update_pull",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    request_body = PullUpdateRequest,
    responses(
        (status = 200, description = "Updated pull request; each changed field adds an event, unchanged ones add none", body = Pull),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: someone else's pull request below developer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
        (status = 409, description = "not_open; pull_exists: the new target already has an open pull request from this source", body = ErrorBody),
        (status = 422, description = "invalid title, body, target or reviewers; reviewers also when it drops a reviewer who marked needs work and you are below admin", body = ErrorBody),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Json(request): Json<PullUpdateRequest>,
) -> Result<Json<Pull>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let repo = access.repo.clone();
    let mut tx = state.db.begin().await?;
    let current = pulls::lock(&mut tx, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        current.author_id == Some(auth.user.id),
        Act::Edit,
    )?;
    if current.state != PullState::Open {
        return Err(conflict("not_open", "the pull request is not open"));
    }
    if let Some(title) = &request.title {
        check_required("title", title, MAX_TITLE)?;
    }
    if let Some(body) = &request.body {
        check_len("body", body, MAX_BODY)?;
    }
    if let Some(target) = &request.target {
        retarget(&state, &repo, &current.source, target).await?;
    }
    let reviewers = match &request.reviewers {
        Some(names) => {
            let had = stored(&state, &repo, number).await?.summary.reviewers;
            let held: Vec<String> = had
                .iter()
                .map(|reviewer| reviewer.username.clone())
                .collect();
            let readers = reviewers(&mut tx, repo.id, current.author_id, names, &held).await?;
            if !permits(repo.visibility, access.role, Action::Manage)
                && let Some(objector) = had.iter().find(|reviewer| {
                    reviewer.state == ReviewState::NeedsWork
                        && !readers
                            .iter()
                            .any(|reader| reader.username == reviewer.username)
                })
            {
                return Err(AppError::invalid(
                    "reviewers",
                    format!(
                        "{} marked needs work, so only a repository admin can remove them",
                        objector.username
                    ),
                ));
            }
            Some(readers)
        }
        None => None,
    };
    pulls::update(
        &mut tx,
        repo.id,
        auth.user.id,
        &current,
        Change {
            title: request.title.as_deref(),
            body: request.body.as_deref(),
            target: request.target.as_deref(),
            draft: request.draft,
            reviewers,
        },
    )
    .await?;
    if let Some(target) = request
        .target
        .as_deref()
        .filter(|target| *target != current.target)
    {
        pull::add_defaults(&mut tx, repo.id, &current, target, auth.user.id).await?;
    }
    if let Some(body) = &request.body {
        issues::reference(
            &mut tx,
            repo.id,
            auth.user.id,
            number,
            &render::scan(body).numbers,
        )
        .await?;
    }
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        pull = number,
        by = auth.user.id,
        "pull request updated"
    );
    let pull = refreshed(&state, &repo, number).await?;
    Ok(Json(present(&state, &access, Some(&auth), pull).await?))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/pulls/{number}/diff",
    tag = "pulls",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "The diff from the merge base to the head, with the commit diff's caps; the whole tree when the histories are unrelated. Merged and declined pull requests keep their last diff", body = Diff),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
    )
)]
pub async fn diff(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, number)): Path<(String, String, i64)>,
) -> Result<Json<Diff>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let pull = refreshed(&state, &access.repo, number).await?;
    let from = pull.merge_base_sha.as_deref().map(rev).transpose()?;
    let to = rev(&pull.head_sha)?;
    let (store, repo) = (state.repos.clone(), access.repo);
    let diff = detached(&state, async move {
        let diff = store
            .diff(&repo.owner, &repo.name, from.as_ref(), &to)
            .await?;
        Ok(tokio::task::spawn_blocking(move || present_diff(diff)).await?)
    })
    .await?;
    Ok(Json(diff))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/pulls/{number}/commits",
    operation_id = "list_pull_commits",
    tag = "pulls",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
        Page,
    ),
    responses(
        (status = 200, description = "Commits from the merge base to the head, children first and otherwise newest first, 50 a page", body = PullCommits),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn commits(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Query(page): Query<Page>,
) -> Result<Json<PullCommits>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let page = page_number(&page)?;
    let pull = refreshed(&state, &access.repo, number).await?;
    let Some(from) = pull.merge_base_sha.as_deref().or(pull.base_sha.as_deref()) else {
        return Ok(Json(PullCommits {
            commits: Vec::new(),
            more: false,
        }));
    };
    let (from, to) = (sha(from)?, sha(&pull.head_sha)?);
    let (store, repo) = (state.repos.clone(), access.repo);
    let listing = detached(&state, async move {
        Ok(store
            .range(&repo.owner, &repo.name, &from, &to, page, PAGE_COMMITS)
            .await?)
    })
    .await?;
    Ok(Json(PullCommits {
        commits: listing.items,
        more: listing.more,
    }))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pulls/{number}/merge",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    request_body = PullMergeRequest,
    responses(
        (status = 200, description = "Merged. merge: a commit with both parents by the merger; squash: one commit authored by the pull request's author; fast_forward: the target moves to the head. A head already in the target is recorded without a new commit. A refused source deletion leaves the merge done and says why in note", body = MergedPull),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below developer or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
        (status = 409, description = "not_open; head_moved: the head is not the one you sent; checks_failed: a merge check fails; conflicted; not_fast_forward; target_moved: the target branch moved, nothing was merged", body = ErrorBody),
        (status = 422, description = "invalid message", body = ErrorBody),
    )
)]
pub async fn merge(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
    Json(request): Json<PullMergeRequest>,
) -> Result<Json<MergedPull>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    allow(&auth, &access, false, Act::Merge)?;
    let message = request
        .message
        .filter(|_| request.strategy != Strategy::FastForward);
    if let Some(message) = &message {
        check_required("message", message, MAX_BODY)?;
    }
    let order = pull::Order {
        number,
        merger: auth.user.clone(),
        strategy: request.strategy,
        head: request.head,
        message,
        delete_source: request.delete_source,
    };
    let (db, store, slots, repo, rules): (_, _, _, Repo, _) = (
        state.db.clone(),
        state.repos.clone(),
        state.history_slots.clone(),
        access.repo.clone(),
        access.rules,
    );
    let (pull, note) =
        tokio::spawn(async move { pull::merge(&db, &store, &slots, &repo, rules, order).await })
            .await??;
    let pull = present(&state, &access, Some(&auth), pull).await?;
    Ok(Json(MergedPull { pull, note }))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pulls/{number}/decline",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "Declined, with a declined event", body = Pull),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: someone else's pull request below developer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
        (status = 409, description = "not_open", body = ErrorBody),
    )
)]
pub async fn decline(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
) -> Result<Json<Pull>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let repo = access.repo.clone();
    let mut tx = state.db.begin().await?;
    let current = pulls::lock(&mut tx, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        current.author_id == Some(auth.user.id),
        Act::SetState,
    )?;
    if current.state != PullState::Open {
        return Err(conflict("not_open", "the pull request is not open"));
    }
    pulls::decline(&mut tx, repo.id, current.id, Some(auth.user.id)).await?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        pull = number,
        by = auth.user.id,
        "pull request declined"
    );
    let pull = stored(&state, &repo, number).await?;
    Ok(Json(present(&state, &access, Some(&auth), pull).await?))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pulls/{number}/reopen",
    tag = "pulls",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("number" = i64, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "Reopened with a reopened event, its head caught up with the source branch", body = Pull),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: someone else's pull request below developer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pull request", body = ErrorBody),
        (status = 409, description = "not_declined; pull_exists: another open pull request uses the same source and target", body = ErrorBody),
        (status = 422, description = "invalid source or target: the branch is gone", body = ErrorBody),
    )
)]
pub async fn reopen(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, number)): Path<(String, String, i64)>,
) -> Result<Json<Pull>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Read).await?;
    let repo = access.repo.clone();
    let mut tx = state.db.begin().await?;
    let current = pulls::lock(&mut tx, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    allow(
        &auth,
        &access,
        current.author_id == Some(auth.user.id),
        Act::SetState,
    )?;
    if current.state != PullState::Declined {
        return Err(conflict("not_declined", "the pull request is not declined"));
    }
    let tips = state
        .repos
        .tips(&repo.owner, &repo.name, &current.source, &current.target)
        .await?;
    if tips.source.is_none() {
        return Err(AppError::invalid(
            "source",
            format!("the source branch {} is gone", current.source),
        ));
    }
    if tips.target.is_none() {
        return Err(AppError::invalid(
            "target",
            format!("the target branch {} is gone", current.target),
        ));
    }
    pulls::reopen(&mut tx, repo.id, current.id, auth.user.id).await?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        pull = number,
        by = auth.user.id,
        "pull request reopened"
    );
    let pull = refreshed(&state, &repo, number).await?;
    Ok(Json(present(&state, &access, Some(&auth), pull).await?))
}

#[cfg(test)]
pub(super) mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::{Reply, TestApp, unknown};

    pub(in crate::api) const PULLS: &str = "/repos/alice/kibotos/pulls";

    pub(in crate::api) struct Team {
        pub app: TestApp,
        pub alice: String,
        pub bob: String,
        pub carol: String,
        pub dave: String,
    }

    pub(in crate::api) async fn team(db: PgPool, visibility: &str) -> Team {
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
        app.commit(
            "alice",
            "kibotos",
            "main",
            &[("src.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n")],
        );
        app.branch("alice", "kibotos", "feature", "main");
        app.commit(
            "alice",
            "kibotos",
            "feature",
            &[("src.txt", b"1\n2\nthree\n4\n5\n6\n7\n8\n")],
        );
        Team {
            app,
            alice,
            bob,
            carol,
            dave,
        }
    }

    pub(in crate::api) async fn open(app: &TestApp, cookie: &str, body: Value) -> Value {
        let reply = app.post(PULLS).cookie(cookie).json(body).send().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json
    }

    pub(in crate::api) async fn feature(team: &Team) -> Value {
        open(
            &team.app,
            &team.alice,
            json!({ "title": "Spell three", "source": "feature", "target": "main", "reviewers": ["bob"] }),
        )
        .await
    }

    pub(in crate::api) async fn show(app: &TestApp, cookie: &str, number: i64) -> Value {
        let reply = app
            .get(&format!("{PULLS}/{number}"))
            .cookie(cookie)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        reply.json
    }

    pub(in crate::api) async fn events(app: &TestApp, cookie: &str, number: i64) -> Vec<Value> {
        let reply = app
            .get(&format!("{PULLS}/{number}/activity"))
            .cookie(cookie)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        reply.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["kind"] == "event")
            .map(|item| item["event"].clone())
            .collect()
    }

    fn invalid(reply: &Reply, field: &str) {
        assert_eq!(
            (reply.status, reply.code(), reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
            "{reply:?}"
        );
    }

    fn refused(reply: &Reply, status: StatusCode, code: &str) {
        assert_eq!((reply.status, reply.code()), (status, code), "{reply:?}");
    }

    fn tip(app: &TestApp, branch: &str) -> Option<String> {
        app.git("alice", "kibotos")
            .find_reference(&format!("refs/heads/{branch}"))
            .ok()
            .and_then(|reference| reference.target())
            .map(|oid| oid.to_string())
    }

    async fn merge_checks(team: &Team, checks: Value) {
        let reply = team
            .app
            .patch("/repos/alice/kibotos")
            .cookie(&team.alice)
            .json(json!({ "merge_checks": checks }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }

    async fn merge(team: &Team, cookie: &str, number: i64, body: Value) -> Reply {
        team.app
            .post(&format!("{PULLS}/{number}/merge"))
            .cookie(cookie)
            .json(body)
            .send()
            .await
    }

    #[sqlx::test]
    async fn compare_shows_what_a_pull_request_would_merge(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let url = |query: &str| format!("/repos/alice/kibotos/compare{query}");
        let reply = app
            .get(&url("?source=feature&target=main"))
            .cookie(&team.carol)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let compare = &reply.json;
        assert_eq!(
            (compare["ahead"].as_u64(), compare["behind"].as_u64()),
            (Some(1), Some(0))
        );
        assert_eq!(compare["merge_base"].as_str(), tip(app, "main").as_deref());
        assert_eq!(compare["commits"].as_array().unwrap().len(), 1);
        assert_eq!(compare["diff"]["files"][0]["path"], "src.txt");
        assert_eq!(compare["pull"], Value::Null);

        let number = feature(&team).await["number"].clone();
        let again = app
            .get(&url("?source=feature&target=main"))
            .cookie(&team.carol)
            .send()
            .await;
        assert_eq!(again.json["pull"], number);

        refused(
            &app.get(&url("?source=nope&target=main"))
                .cookie(&team.carol)
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "unknown_ref",
        );
        invalid(
            &app.get(&url("?target=main"))
                .cookie(&team.carol)
                .send()
                .await,
            "source",
        );
        invalid(
            &app.get(&url("?source=feature&target=feature"))
                .cookie(&team.carol)
                .send()
                .await,
            "target",
        );
        invalid(
            &app.get(&url("?source=a..b&target=main"))
                .cookie(&team.carol)
                .send()
                .await,
            "source",
        );
        refused(
            &app.get(&url("?source=feature&target=main"))
                .cookie(&team.dave)
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.get(&url("?source=feature&target=main")).send().await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
    }

    #[sqlx::test]
    async fn open_a_pull_request_that_shares_numbers_with_issues(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let issue = app
            .post("/repos/alice/kibotos/issues")
            .cookie(&team.alice)
            .json(json!({ "title": "Three is a word" }))
            .send()
            .await;
        assert_eq!(issue.json["number"], 1);
        let pull = open(
            app,
            &team.alice,
            json!({ "title": "Spell three", "body": "fixes #1", "source": "feature", "target": "main", "reviewers": ["bob", "carol"] }),
        )
        .await;
        assert_eq!(pull["number"], 2);
        assert_eq!(pull["state"], "open");
        assert_eq!(pull["author"], "alice");
        assert_eq!(
            (pull["source"].as_str(), pull["target"].as_str()),
            (Some("feature"), Some("main"))
        );
        assert_eq!(pull["head_sha"].as_str(), tip(app, "feature").as_deref());
        assert_eq!(pull["merge_base"].as_str(), tip(app, "main").as_deref());
        assert_eq!(pull["ahead"], 1);
        assert_eq!(pull["draft"], false);
        assert_eq!(
            pull["html"],
            "<p>fixes <a href=\"/alice/kibotos/issues/1\" rel=\"noopener noreferrer\">#1</a></p>\n"
        );
        assert_eq!(
            pull["mergeability"],
            json!({ "status": "clean", "fast_forward": true, "conflicts": [] })
        );
        let reviewers: Vec<(&str, &str)> = pull["reviewers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["username"].as_str().unwrap(),
                    r["state"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(reviewers, [("bob", "pending"), ("carol", "pending")]);
        assert_eq!(
            pull["checks"],
            json!([
                { "kind": "conflicts", "passed": true, "have": null, "need": null, "reviewers": [], "pipeline": null, "status": null },
                { "kind": "draft", "passed": true, "have": null, "need": null, "reviewers": [], "pipeline": null, "status": null },
            ])
        );
        assert_eq!(
            pull["can"],
            json!({ "edit": true, "review": false, "merge": true, "set_state": true, "comment": true })
        );
        let head = app
            .git("alice", "kibotos")
            .find_reference("refs/pull/2/head")
            .unwrap()
            .target()
            .unwrap()
            .to_string();
        assert_eq!(Some(head), tip(app, "feature"));
        let repo = app
            .get("/repos/alice/kibotos")
            .cookie(&team.carol)
            .send()
            .await;
        assert_eq!(
            (
                repo.json["open_pulls"].as_i64(),
                repo.json["open_issues"].as_i64()
            ),
            (Some(1), Some(1))
        );
        let issue = app
            .get("/repos/alice/kibotos/issues/1/timeline")
            .cookie(&team.alice)
            .send()
            .await;
        assert_eq!(
            issue.json["items"][0]["event"],
            json!({ "kind": "referenced", "source": 2 })
        );

        let as_carol = show(app, &team.carol, 2).await;
        assert_eq!(
            as_carol["can"],
            json!({ "edit": false, "review": true, "merge": false, "set_state": false, "comment": true })
        );
        let as_anyone = app.get(&format!("{PULLS}/2")).send().await;
        refused(&as_anyone, StatusCode::NOT_FOUND, "not_found");
        refused(
            &app.get(&format!("{PULLS}/2"))
                .cookie(&team.dave)
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.get(&format!("{PULLS}/9"))
                .cookie(&team.alice)
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
    }

    #[sqlx::test]
    async fn opening_is_refused_with_the_field_at_fault(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "same", "main");
        let body = |patch: Value| {
            let mut body = json!({ "title": "t", "source": "feature", "target": "main" });
            body.as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            body
        };
        let post = |cookie: &str, body: Value| {
            let cookie = cookie.to_owned();
            async move { app.post(PULLS).cookie(&cookie).json(body).send().await }
        };
        let many: Vec<String> = (0..21).map(|n| format!("u{n}")).collect();
        for (patch, field) in [
            (json!({ "title": " " }), "title"),
            (json!({ "title": "x".repeat(256) }), "title"),
            (json!({ "body": "\0" }), "body"),
            (json!({ "source": "" }), "source"),
            (json!({ "source": "nope" }), "source"),
            (json!({ "source": "same" }), "source"),
            (json!({ "target": "nope" }), "target"),
            (json!({ "target": "feature" }), "target"),
            (json!({ "reviewers": ["bob"] }), "reviewers"),
            (json!({ "reviewers": ["dave"] }), "reviewers"),
            (json!({ "reviewers": ["nobody"] }), "reviewers"),
            (json!({ "reviewers": many }), "reviewers"),
        ] {
            invalid(&post(&team.bob, body(patch.clone())).await, field);
        }
        refused(
            &app.post(PULLS).json(body(json!({}))).send().await,
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
        );
        refused(
            &post(&team.dave, body(json!({}))).await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        let token = app.token(&team.bob, &["repo:read"]).await;
        refused(
            &app.post(PULLS)
                .bearer(&token)
                .json(body(json!({})))
                .send()
                .await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        assert_eq!(
            post(&team.carol, body(json!({ "reviewers": ["alice"] })))
                .await
                .status,
            StatusCode::CREATED
        );
        refused(
            &post(&team.bob, body(json!({}))).await,
            StatusCode::CONFLICT,
            "pull_exists",
        );
    }

    #[sqlx::test]
    async fn list_filters_by_state_author_and_reviewer(db: PgPool) {
        let team = team(db, "public").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "fix", "main");
        app.commit("alice", "kibotos", "fix", &[("fix.txt", b"fix\n")]);
        feature(&team).await;
        open(
            app,
            &team.bob,
            json!({ "title": "Fix", "source": "fix", "target": "main" }),
        )
        .await;
        let reply = app
            .post(&format!("{PULLS}/2/decline"))
            .cookie(&team.bob)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let list =
            |query: &'static str| async move { app.get(&format!("{PULLS}{query}")).send().await };
        let numbers = |reply: &Reply| -> Vec<i64> {
            reply.json["pulls"]
                .as_array()
                .unwrap()
                .iter()
                .map(|pull| pull["number"].as_i64().unwrap())
                .collect()
        };
        let open = list("").await;
        assert_eq!(numbers(&open), [1]);
        assert_eq!(
            (
                open.json["open"].as_i64(),
                open.json["merged"].as_i64(),
                open.json["declined"].as_i64()
            ),
            (Some(1), Some(0), Some(1))
        );
        assert!(open.json["pulls"][0].get("body").is_none());
        assert_eq!(
            open.json["pulls"][0]["tasks"],
            json!({ "open": 0, "resolved": 0 })
        );
        assert_eq!(numbers(&list("?state=all").await), [2, 1]);
        assert_eq!(numbers(&list("?state=declined").await), [2]);
        assert_eq!(numbers(&list("?state=all&author=bob").await), [2]);
        assert_eq!(numbers(&list("?reviewer=bob").await), [1]);
        assert_eq!(numbers(&list("?reviewer=nobody").await), Vec::<i64>::new());
        invalid(&list("?state=closed").await, "state");
        invalid(&list("?page=0").await, "page");
    }

    #[sqlx::test]
    async fn authors_and_developers_edit_and_retarget(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "next", "main");
        feature(&team).await;
        let patch = |cookie: &str, body: Value| {
            let cookie = cookie.to_owned();
            async move {
                app.patch(&format!("{PULLS}/1"))
                    .cookie(&cookie)
                    .json(body)
                    .send()
                    .await
            }
        };
        let reply = patch(
            &team.alice,
            json!({ "title": "Spell three out", "body": "now", "target": "next", "reviewers": ["carol"], "draft": true }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["title"], "Spell three out");
        assert_eq!(reply.json["target"], "next");
        assert_eq!(reply.json["draft"], true);
        assert_eq!(reply.json["reviewers"][0]["username"], "carol");
        assert_eq!(
            reply.json["mergeability"]["status"], "clean",
            "the snapshot follows the new target"
        );
        assert_eq!(
            reply.json["checks"][1],
            json!({ "kind": "draft", "passed": false, "have": null, "need": null, "reviewers": [], "pipeline": null, "status": null })
        );
        let kinds: Vec<Value> = events(app, &team.alice, 1)
            .await
            .into_iter()
            .map(|e| e["kind"].clone())
            .collect();
        assert_eq!(
            kinds,
            [
                "title_changed",
                "retargeted",
                "reviewer_removed",
                "reviewer_added"
            ]
        );

        let by_bob = patch(&team.bob, json!({ "draft": false })).await;
        assert_eq!(
            by_bob.status,
            StatusCode::OK,
            "developers edit any pull request"
        );
        refused(
            &patch(&team.carol, json!({ "title": "mine" })).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        refused(
            &patch(&team.dave, json!({ "title": "mine" })).await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        invalid(
            &patch(&team.alice, json!({ "target": "gone" })).await,
            "target",
        );
        invalid(
            &patch(&team.alice, json!({ "target": "feature" })).await,
            "target",
        );
        invalid(&patch(&team.alice, json!({ "title": "" })).await, "title");
        invalid(
            &patch(&team.alice, json!({ "reviewers": ["alice"] })).await,
            "reviewers",
        );
        refused(
            &app.patch(&format!("{PULLS}/7"))
                .cookie(&team.alice)
                .json(json!({}))
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );

        app.branch("alice", "kibotos", "other", "feature");
        open(
            app,
            &team.alice,
            json!({ "title": "o", "source": "feature", "target": "main" }),
        )
        .await;
        refused(
            &patch(&team.alice, json!({ "target": "main" })).await,
            StatusCode::CONFLICT,
            "pull_exists",
        );
        let reply = app
            .post(&format!("{PULLS}/1/decline"))
            .cookie(&team.alice)
            .send()
            .await;
        assert_eq!(reply.json["state"], "declined");
        refused(
            &patch(&team.alice, json!({ "title": "late" })).await,
            StatusCode::CONFLICT,
            "not_open",
        );
    }

    #[sqlx::test]
    async fn reads_catch_up_with_pushes_and_deleted_branches(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let first = feature(&team).await;
        let old_head = first["head_sha"].as_str().unwrap().to_owned();
        let new_head = app.commit("alice", "kibotos", "feature", &[("more.txt", b"more\n")]);
        let pull = show(app, &team.carol, 1).await;
        assert_eq!(pull["head_sha"], new_head.as_str());
        assert_eq!(pull["ahead"], 2);
        let head = app
            .git("alice", "kibotos")
            .find_reference("refs/pull/1/head")
            .unwrap()
            .target()
            .unwrap();
        assert_eq!(head.to_string(), new_head);
        assert_eq!(
            events(app, &team.carol, 1).await,
            [
                json!({ "kind": "updated", "from": old_head, "to": new_head, "added": 1, "forced": false })
            ]
        );
        let commits = app
            .get(&format!("{PULLS}/1/commits"))
            .cookie(&team.carol)
            .send()
            .await;
        assert_eq!(commits.json["commits"].as_array().unwrap().len(), 2);
        assert_eq!(commits.json["more"], false);
        invalid(
            &app.get(&format!("{PULLS}/1/commits?page=0"))
                .cookie(&team.carol)
                .send()
                .await,
            "page",
        );
        let diff = app
            .get(&format!("{PULLS}/1/diff"))
            .cookie(&team.carol)
            .send()
            .await;
        let paths: Vec<&str> = diff.json["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["more.txt", "src.txt"]);
        refused(
            &app.get(&format!("{PULLS}/1/diff"))
                .cookie(&team.dave)
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.get(&format!("{PULLS}/1/commits")).send().await,
            StatusCode::NOT_FOUND,
            "not_found",
        );

        app.git("alice", "kibotos")
            .find_reference("refs/heads/feature")
            .unwrap()
            .delete()
            .unwrap();
        let gone = show(app, &team.carol, 1).await;
        assert_eq!(gone["state"], "declined");
        assert_eq!(gone["can"]["merge"], false);
        let diff = app
            .get(&format!("{PULLS}/1/diff"))
            .cookie(&team.carol)
            .send()
            .await;
        assert_eq!(
            diff.json["files"].as_array().unwrap().len(),
            2,
            "a declined pull request keeps its diff"
        );
        invalid(
            &app.post(&format!("{PULLS}/1/reopen"))
                .cookie(&team.alice)
                .send()
                .await,
            "source",
        );
    }

    #[sqlx::test]
    async fn merge_waits_for_its_checks_then_merges_and_deletes_the_source(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        merge_checks(
            &team,
            json!({ "required_approvals": 1, "resolved_tasks": true, "no_needs_work": true }),
        )
        .await;
        let pull = feature(&team).await;
        let head = pull["head_sha"].as_str().unwrap().to_owned();
        assert_eq!(
            pull["checks"][0],
            json!({ "kind": "approvals", "passed": false, "have": 0, "need": 1, "reviewers": [], "pipeline": null, "status": null })
        );
        let order =
            |strategy: &str| json!({ "strategy": strategy, "head": head, "delete_source": true });
        refused(
            &merge(&team, &team.alice, 1, order("merge")).await,
            StatusCode::CONFLICT,
            "checks_failed",
        );
        refused(
            &merge(&team, &team.carol, 1, order("merge")).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        refused(
            &merge(&team, &team.dave, 1, order("merge")).await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.post(&format!("{PULLS}/1/merge"))
                .json(order("merge"))
                .send()
                .await,
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
        );
        invalid(
            &merge(
                &team,
                &team.alice,
                1,
                json!({ "strategy": "merge", "head": head, "message": " " }),
            )
            .await,
            "message",
        );
        let reply = app
            .put(&format!("{PULLS}/1/review"))
            .cookie(&team.bob)
            .json(json!({ "state": "approved" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        refused(
            &merge(
                &team,
                &team.alice,
                1,
                json!({ "strategy": "merge", "head": "0".repeat(40) }),
            )
            .await,
            StatusCode::CONFLICT,
            "head_moved",
        );
        let main_before = tip(app, "main").unwrap();
        let reply = merge(&team, &team.bob, 1, order("merge")).await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["state"], "merged");
        assert_eq!(reply.json["strategy"], "merge");
        assert_eq!(reply.json["merged_by"], "bob");
        assert_eq!(reply.json["note"], Value::Null);
        assert_eq!(reply.json["checks"], json!([]));
        let merged = reply.json["merge_sha"].as_str().unwrap().to_owned();
        assert_eq!(tip(app, "main").as_deref(), Some(merged.as_str()));
        assert_eq!(tip(app, "feature"), None, "the source branch is deleted");
        let repo = app.git("alice", "kibotos");
        let commit = repo
            .find_commit(git2::Oid::from_str(&merged).unwrap())
            .unwrap();
        assert_eq!(
            commit.message().ok(),
            Some("Merge pull request #1 from feature\n\nSpell three\n")
        );
        let parents: Vec<String> = commit.parent_ids().map(|id| id.to_string()).collect();
        assert_eq!(parents, [main_before, head.clone()]);
        assert_eq!(commit.author().name().ok(), Some("bob"));
        let kinds: Vec<Value> = events(app, &team.alice, 1)
            .await
            .into_iter()
            .map(|e| e["kind"].clone())
            .collect();
        assert_eq!(kinds, ["approved", "merged"]);
        refused(
            &merge(&team, &team.alice, 1, order("merge")).await,
            StatusCode::CONFLICT,
            "not_open",
        );
        let repo_detail = app
            .get("/repos/alice/kibotos")
            .cookie(&team.alice)
            .send()
            .await;
        assert_eq!(repo_detail.json["open_pulls"], 0);
    }

    #[sqlx::test]
    async fn only_reviewers_with_a_role_approve_and_count_toward_merge_checks(db: PgPool) {
        let team = team(db, "public").await;
        let app = &team.app;
        merge_checks(
            &team,
            json!({ "required_approvals": 1, "resolved_tasks": false, "no_needs_work": true }),
        )
        .await;
        let head = feature(&team).await["head_sha"].clone();
        let review = |cookie: &str, state: &str| {
            app.put(&format!("{PULLS}/1/review"))
                .cookie(cookie)
                .json(json!({ "state": state }))
                .send()
        };
        for state in ["approved", "needs_work"] {
            refused(
                &review(&team.dave, state).await,
                StatusCode::FORBIDDEN,
                "forbidden",
            );
        }
        let reply = review(&team.bob, "approved").await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(show(app, &team.alice, 1).await["checks"][0]["have"], 1);

        let reply = app
            .delete("/repos/alice/kibotos/collaborators/bob")
            .cookie(&team.alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{reply:?}");
        let pull = show(app, &team.alice, 1).await;
        assert_eq!(pull["reviewers"][0]["state"], "approved");
        assert_eq!(pull["checks"][0]["have"], 0);
        let reply = merge(
            &team,
            &team.alice,
            1,
            json!({ "strategy": "merge", "head": head }),
        )
        .await;
        refused(&reply, StatusCode::CONFLICT, "checks_failed");
        assert_eq!(
            reply.message(),
            "merge checks failed: 0 of 1 approvals",
            "{reply:?}"
        );
    }

    #[sqlx::test]
    async fn a_merge_runs_push_pipelines_and_push_webhooks_like_a_push(db: PgPool) {
        let team = team(db, "private").await;
        let app = team.app.with(|state| {
            state.hooks = crate::outbound::Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]);
        });
        app.commit(
            "alice",
            "kibotos",
            "main",
            &[(
                ".kibotos-ci.yml",
                b"jobs:\n  build: {image: x, script: [x]}\n",
            )],
        );
        let hook = app
            .post("/repos/alice/kibotos/hooks")
            .cookie(&team.alice)
            .json(json!({ "url": "http://127.0.0.1:9/hook", "events": ["push"], "secret": "0123456789abcdef" }))
            .send()
            .await;
        assert_eq!(hook.status, StatusCode::CREATED, "{hook:?}");
        let hook = hook.json["webhook"]["id"].clone();
        let head = open(
            &app,
            &team.alice,
            json!({ "title": "Spell three", "source": "feature", "target": "main" }),
        )
        .await["head_sha"]
            .clone();
        let reply = app
            .post(&format!("{PULLS}/1/merge"))
            .cookie(&team.alice)
            .json(json!({ "strategy": "merge", "head": head, "delete_source": true }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let merged = reply.json["merge_sha"].clone();

        let pipelines = app
            .get("/repos/alice/kibotos/pipelines")
            .cookie(&team.alice)
            .send()
            .await;
        let at_merge: Vec<(&Value, &Value, &Value)> = pipelines.json["pipelines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|pipeline| pipeline["commit_sha"] == merged)
            .map(|pipeline| {
                (
                    &pipeline["branch"],
                    &pipeline["trigger"],
                    &pipeline["actor"],
                )
            })
            .collect();
        assert_eq!(
            at_merge,
            [(&json!("main"), &json!("push"), &json!("alice"))],
            "{pipelines:?}"
        );

        let deliveries = app
            .get(&format!("/repos/alice/kibotos/hooks/{hook}/deliveries"))
            .cookie(&team.alice)
            .send()
            .await;
        let pushes = deliveries.json["deliveries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|delivery| delivery["event"] == "push")
            .count();
        assert_eq!(pushes, 2, "main moved and feature deleted: {deliveries:?}");
    }

    async fn claim_and_finish(app: &TestApp, runner: &str, exit_code: i32) -> i64 {
        let claim = app.post("/runner/claim").bearer(runner).send().await;
        assert_eq!(claim.status, StatusCode::OK, "{claim:?}");
        let id = claim.json["job"]["id"].as_i64().unwrap();
        let reply = app
            .post(&format!("/runner/jobs/{id}/finish"))
            .bearer(runner)
            .json(json!({ "attempt": claim.json["job"]["attempt"], "exit_code": exit_code }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{reply:?}");
        claim.json["pipeline"]["id"].as_i64().unwrap()
    }

    #[sqlx::test]
    async fn a_passing_pipeline_gates_the_merge_until_the_head_is_green(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let runner = app.runner("one").await;
        merge_checks(
            &team,
            json!({ "required_approvals": 0, "resolved_tasks": false, "no_needs_work": false, "passing_ci": true }),
        )
        .await;
        let pull = feature(&team).await;
        let ci = |pull: &Value| {
            pull["checks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|check| check["kind"] == "ci")
                .cloned()
                .unwrap()
        };
        assert_eq!(
            ci(&pull),
            json!({ "kind": "ci", "passed": false, "have": null, "need": null, "reviewers": [], "pipeline": null, "status": null })
        );
        assert_eq!(pull["pipeline"], Value::Null);
        let order = |head: &Value| json!({ "strategy": "merge", "head": head });
        let reply = merge(&team, &team.alice, 1, order(&pull["head_sha"])).await;
        refused(&reply, StatusCode::CONFLICT, "checks_failed");
        assert!(
            reply.json["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no pipeline has run on the head commit"),
            "{reply:?}"
        );

        app.commit(
            "alice",
            "kibotos",
            "feature",
            &[(
                ".kibotos-ci.yml",
                b"jobs:\n  check: {image: x, script: [x], only: {pull_requests: true}}\n",
            )],
        );
        let pull = show(app, &team.bob, 1).await;
        let id = pull["pipeline"]["id"].clone();
        assert_eq!(pull["pipeline"]["status"], "queued");
        assert_eq!(
            (&ci(&pull)["pipeline"], &ci(&pull)["status"]),
            (&id, &json!("queued"))
        );
        let reply = app
            .get(&format!("/repos/alice/kibotos/pipelines/{id}"))
            .cookie(&team.bob)
            .send()
            .await;
        assert_eq!(
            (
                &reply.json["trigger"],
                &reply.json["ref"],
                &reply.json["pull"]
            ),
            (
                &json!("pull_request"),
                &json!("refs/pull/1/head"),
                &json!(1)
            )
        );
        let reply = merge(&team, &team.alice, 1, order(&pull["head_sha"])).await;
        assert!(
            reply.json["error"]["message"]
                .as_str()
                .unwrap()
                .contains(&format!("pipeline #{id} is queued")),
            "{reply:?}"
        );

        claim_and_finish(app, &runner, 1).await;
        let pull = show(app, &team.bob, 1).await;
        assert_eq!(
            (&ci(&pull)["passed"], &ci(&pull)["status"]),
            (&json!(false), &json!("failed"))
        );
        let reply = merge(&team, &team.alice, 1, order(&pull["head_sha"])).await;
        assert!(
            reply.json["error"]["message"]
                .as_str()
                .unwrap()
                .contains(&format!("pipeline #{id} failed")),
            "{reply:?}"
        );

        let retry = app
            .post(&format!("/repos/alice/kibotos/pipelines/{id}/retry"))
            .cookie(&team.bob)
            .send()
            .await;
        assert_eq!(retry.status, StatusCode::CREATED, "{retry:?}");
        claim_and_finish(app, &runner, 0).await;
        let pull = show(app, &team.bob, 1).await;
        assert_eq!(
            (
                &ci(&pull)["passed"],
                &ci(&pull)["pipeline"],
                &ci(&pull)["status"]
            ),
            (&json!(true), &retry.json["id"], &json!("succeeded"))
        );
        let reply = merge(&team, &team.alice, 1, order(&pull["head_sha"])).await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }

    #[sqlx::test]
    async fn squash_and_fast_forward_merges(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let pull = open(
            app,
            &team.bob,
            json!({ "title": "Spell three", "body": "Words read better.", "source": "feature", "target": "main" }),
        )
        .await;
        let head = pull["head_sha"].as_str().unwrap().to_owned();
        app.branch("alice", "kibotos", "ahead", "main");
        app.commit("alice", "kibotos", "ahead", &[("a.txt", b"a\n")]);
        let ahead = open(
            app,
            &team.alice,
            json!({ "title": "Ahead", "source": "ahead", "target": "main" }),
        )
        .await;
        let ahead_head = ahead["head_sha"].as_str().unwrap().to_owned();

        let reply = merge(
            &team,
            &team.alice,
            1,
            json!({ "strategy": "squash", "head": head }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let squashed = reply.json["merge_sha"].as_str().unwrap().to_owned();
        let repo = app.git("alice", "kibotos");
        let commit = repo
            .find_commit(git2::Oid::from_str(&squashed).unwrap())
            .unwrap();
        assert_eq!(commit.parent_count(), 1);
        assert_eq!(commit.author().name().ok(), Some("bob"));
        assert_eq!(commit.author().email().ok(), Some("bob@example.com"));
        assert_eq!(commit.committer().name().ok(), Some("alice"));
        assert_eq!(
            commit.message().ok(),
            Some("Spell three (#1)\n\nWords read better.\n")
        );
        assert_eq!(
            tip(app, "feature").as_deref(),
            Some(head.as_str()),
            "kept without delete_source"
        );

        let diverged = show(app, &team.alice, 2).await;
        assert_eq!(diverged["mergeability"]["fast_forward"], false);
        refused(
            &merge(
                &team,
                &team.alice,
                2,
                json!({ "strategy": "fast_forward", "head": ahead_head }),
            )
            .await,
            StatusCode::CONFLICT,
            "not_fast_forward",
        );
        app.branch("alice", "kibotos", "next", "main");
        app.commit("alice", "kibotos", "next", &[("n.txt", b"n\n")]);
        let next = open(
            app,
            &team.alice,
            json!({ "title": "Next", "source": "next", "target": "main" }),
        )
        .await;
        assert_eq!(next["mergeability"]["fast_forward"], true);
        let next_head = next["head_sha"].as_str().unwrap().to_owned();
        let reply = merge(
            &team,
            &team.alice,
            3,
            json!({ "strategy": "fast_forward", "head": next_head, "message": " ", "delete_source": true }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["merge_sha"], next_head.as_str());
        assert_eq!(tip(app, "main"), Some(next_head));
    }

    #[sqlx::test]
    async fn conflicts_block_the_merge(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let pull = feature(&team).await;
        app.commit(
            "alice",
            "kibotos",
            "main",
            &[("src.txt", b"1\n2\nTHREE\n4\n5\n6\n7\n8\n")],
        );
        let conflicted = show(app, &team.alice, 1).await;
        assert_eq!(
            conflicted["mergeability"],
            json!({ "status": "conflicted", "fast_forward": false, "conflicts": ["src.txt"] })
        );
        assert_eq!(conflicted["checks"][0]["passed"], false);
        let head = pull["head_sha"].clone();
        refused(
            &merge(
                &team,
                &team.alice,
                1,
                json!({ "strategy": "squash", "head": head }),
            )
            .await,
            StatusCode::CONFLICT,
            "checks_failed",
        );
    }

    #[sqlx::test]
    async fn a_source_another_pull_request_uses_is_kept_with_a_note(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "next", "main");
        let pull = feature(&team).await;
        open(
            app,
            &team.alice,
            json!({ "title": "Also next", "source": "feature", "target": "next" }),
        )
        .await;
        let reply = merge(
            &team,
            &team.alice,
            1,
            json!({ "strategy": "merge", "head": pull["head_sha"], "message": "Custom\n\nbody", "delete_source": true }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(
            reply.json["note"],
            "feature was kept: another open pull request uses it"
        );
        assert!(tip(app, "feature").is_some());
        let sha = reply.json["merge_sha"].as_str().unwrap();
        let repo = app.git("alice", "kibotos");
        let commit = repo.find_commit(git2::Oid::from_str(sha).unwrap()).unwrap();
        assert_eq!(commit.message().ok(), Some("Custom\n\nbody\n"));
    }

    #[sqlx::test]
    async fn decline_and_reopen(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        feature(&team).await;
        let post = |action: &str, cookie: &str| {
            let (action, cookie) = (action.to_owned(), cookie.to_owned());
            async move {
                app.post(&format!("{PULLS}/1/{action}"))
                    .cookie(&cookie)
                    .send()
                    .await
            }
        };
        refused(
            &post("reopen", &team.alice).await,
            StatusCode::CONFLICT,
            "not_declined",
        );
        refused(
            &post("decline", &team.carol).await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        refused(
            &post("decline", &team.dave).await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.post(&format!("{PULLS}/1/decline")).send().await,
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
        );
        let declined = post("decline", &team.bob).await;
        assert_eq!(declined.status, StatusCode::OK, "{declined:?}");
        assert_eq!(declined.json["state"], "declined");
        assert!(declined.json["closed_at"].is_string());
        assert_eq!(declined.json["checks"], json!([]));
        refused(
            &post("decline", &team.alice).await,
            StatusCode::CONFLICT,
            "not_open",
        );

        let pushed = app.commit("alice", "kibotos", "feature", &[("late.txt", b"late\n")]);
        let reopened = post("reopen", &team.alice).await;
        assert_eq!(reopened.status, StatusCode::OK, "{reopened:?}");
        assert_eq!(reopened.json["state"], "open");
        assert_eq!(reopened.json["closed_at"], Value::Null);
        assert_eq!(
            reopened.json["head_sha"],
            pushed.as_str(),
            "reopen catches up the head"
        );
        let kinds: Vec<Value> = events(app, &team.alice, 1)
            .await
            .into_iter()
            .map(|e| e["kind"].clone())
            .collect();
        assert_eq!(kinds, ["declined", "reopened", "updated"]);

        post("decline", &team.alice).await;
        open(
            app,
            &team.bob,
            json!({ "title": "again", "source": "feature", "target": "main" }),
        )
        .await;
        refused(
            &post("reopen", &team.alice).await,
            StatusCode::CONFLICT,
            "pull_exists",
        );
    }

    #[sqlx::test]
    async fn deleting_the_source_retargets_pull_requests_into_it(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let first = feature(&team).await;
        app.branch("alice", "kibotos", "stacked", "feature");
        app.commit("alice", "kibotos", "stacked", &[("next.txt", b"next\n")]);
        open(
            app,
            &team.alice,
            json!({ "title": "Stacked", "source": "stacked", "target": "feature" }),
        )
        .await;
        let reply = merge(
            &team,
            &team.bob,
            1,
            json!({ "strategy": "merge", "head": first["head_sha"], "delete_source": true }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["note"], Value::Null);
        assert!(tip(app, "feature").is_none());
        let stacked = show(app, &team.alice, 2).await;
        assert_eq!(
            (&stacked["state"], &stacked["target"]),
            (&json!("open"), &json!("main"))
        );
        assert_eq!(stacked["mergeability"]["status"], "clean");
        let activity = app
            .get(&format!("{PULLS}/2/activity"))
            .cookie(&team.alice)
            .send()
            .await;
        let retargeted: Vec<(&Value, &Value)> = activity.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| (&item["actor"], &item["event"]))
            .collect();
        assert_eq!(
            retargeted,
            [(
                &json!("bob"),
                &json!({ "kind": "retargeted", "from": "feature", "to": "main" })
            )]
        );
    }

    #[sqlx::test]
    async fn a_source_whose_stacked_pull_request_cannot_move_is_kept(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let first = feature(&team).await;
        app.branch("alice", "kibotos", "stacked", "feature");
        app.commit("alice", "kibotos", "stacked", &[("next.txt", b"next\n")]);
        for target in ["feature", "main"] {
            open(
                app,
                &team.alice,
                json!({ "title": "Stacked", "source": "stacked", "target": target }),
            )
            .await;
        }
        let reply = merge(
            &team,
            &team.bob,
            1,
            json!({ "strategy": "merge", "head": first["head_sha"], "delete_source": true }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(
            reply.json["note"],
            "feature was kept: pull request #2 into it can't move to main, which already has an open pull request from stacked"
        );
        assert!(tip(app, "feature").is_some());
        let stacked = show(app, &team.alice, 2).await;
        assert_eq!(
            (&stacked["state"], &stacked["target"]),
            (&json!("open"), &json!("feature"))
        );
        assert_eq!(events(app, &team.alice, 2).await, Vec::<Value>::new());
    }

    #[sqlx::test]
    async fn a_push_resets_needs_work_to_pending(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        merge_checks(
            &team,
            json!({ "required_approvals": 0, "resolved_tasks": false, "no_needs_work": true }),
        )
        .await;
        feature(&team).await;
        for (cookie, state) in [(&team.bob, "needs_work"), (&team.carol, "approved")] {
            let reply = app
                .put(&format!("{PULLS}/1/review"))
                .cookie(cookie)
                .json(json!({ "state": state }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        }
        let head = app.commit("alice", "kibotos", "feature", &[("fix.txt", b"fixed\n")]);
        let pull = show(app, &team.alice, 1).await;
        let states: Vec<(&Value, &Value)> = pull["reviewers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reviewer| (&reviewer["username"], &reviewer["state"]))
            .collect();
        assert_eq!(
            states,
            [
                (&json!("bob"), &json!("pending")),
                (&json!("carol"), &json!("approved"))
            ]
        );
        let reply = merge(
            &team,
            &team.alice,
            1,
            json!({ "strategy": "merge", "head": head }),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }

    #[sqlx::test]
    async fn only_an_admin_removes_a_reviewer_who_marked_needs_work(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        merge_checks(
            &team,
            json!({ "required_approvals": 0, "resolved_tasks": false, "no_needs_work": true }),
        )
        .await;
        let pull = open(
            app,
            &team.bob,
            json!({ "title": "Spell three", "source": "feature", "target": "main", "reviewers": ["carol"] }),
        )
        .await;
        let reply = app
            .put(&format!("{PULLS}/1/review"))
            .cookie(&team.carol)
            .json(json!({ "state": "needs_work" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let unreview = |cookie: &str| {
            let cookie = cookie.to_owned();
            async move {
                app.patch(&format!("{PULLS}/1"))
                    .cookie(&cookie)
                    .json(json!({ "reviewers": [] }))
                    .send()
                    .await
            }
        };
        let refusal = unreview(&team.bob).await;
        invalid(&refusal, "reviewers");
        assert_eq!(
            refusal.json["error"]["message"],
            "carol marked needs work, so only a repository admin can remove them"
        );
        let order = json!({ "strategy": "merge", "head": pull["head_sha"] });
        refused(
            &merge(&team, &team.bob, 1, order.clone()).await,
            StatusCode::CONFLICT,
            "checks_failed",
        );
        let removed = unreview(&team.alice).await;
        assert_eq!(removed.status, StatusCode::OK, "{removed:?}");
        assert_eq!(removed.json["reviewers"], json!([]));
        let merged = merge(&team, &team.bob, 1, order).await;
        assert_eq!(merged.status, StatusCode::OK, "{merged:?}");
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        for (call, body, field) in [
            (
                app.post("/repos/alice/kibotos/pulls"),
                json!({ "title": "Spell three", "source": "feature", "target": "main", "description": "x" }),
                "description",
            ),
            (
                app.patch("/repos/alice/kibotos/pulls/1"),
                json!({ "reviewer": ["bob"] }),
                "reviewer",
            ),
            (
                app.post("/repos/alice/kibotos/pulls/1/merge"),
                json!({ "strategy": "merge", "head": "abc", "delete_branch": true }),
                "delete_branch",
            ),
        ] {
            unknown(&call.cookie(&team.alice).json(body).send().await, field);
        }
    }
}
