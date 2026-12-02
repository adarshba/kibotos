use std::collections::BTreeSet;
use std::error::Error as _;

use kibotos_core::ci::{PipelineStatus, Trigger};
use kibotos_core::{
    Check, Condition, Event, Facts, PullState, Restriction, ReviewState, Rule, Rules, Strategy,
    applicable, checks, quotas,
};
use kibotos_db::pipelines::{self, Badge};
use kibotos_db::pulls::{self, Change, Current, Pull, Reviewer, Snapshot};
use kibotos_db::repos::{self, Reader, Repo};
use kibotos_db::users::{self, User};
use kibotos_db::{branch_permissions, default_reviewers};
use kibotos_git::{MergeRequest, Sha, Signer, Store, Tips};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tokio::sync::Semaphore;

use crate::ci::{self, Target};
use crate::error::AppError;
use crate::hook::{self, RefUpdate};

#[derive(Debug, Clone)]
pub struct Order {
    pub number: i64,
    pub merger: User,
    pub strategy: Strategy,
    pub head: String,
    pub message: Option<String>,
    pub delete_source: bool,
}

pub async fn refresh(
    db: &PgPool,
    store: &Store,
    slots: &Semaphore,
    repo: &Repo,
    number: i64,
    actor: Option<i64>,
) -> Result<Pull, AppError> {
    let pull = pulls::find(db, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    if pull.summary.state != PullState::Open {
        return Ok(pull);
    }
    let tips = store
        .tips(
            &repo.owner,
            &repo.name,
            &pull.summary.source,
            &pull.summary.target,
        )
        .await?;
    if is_current(&pull.head_sha, pull.base_sha.as_deref(), &tips) {
        return Ok(pull);
    }
    let _slot = slots.acquire().await.map_err(AppError::internal)?;
    let mut tx = db.begin().await?;
    let row = pulls::lock(&mut tx, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    let mut moved = None;
    if row.state == PullState::Open {
        let tips = store
            .tips(&repo.owner, &repo.name, &row.source, &row.target)
            .await?;
        moved = catch_up(&mut tx, store, repo, &row, tips, actor).await?;
    }
    tx.commit().await?;
    if let Some(head) = moved {
        ci::enqueue_logged(db, store, repo, &pull_target(&row, head.as_str(), actor)).await;
    }
    pulls::find(db, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)
}

pub async fn head_pipeline(
    conn: &mut PgConnection,
    repo_id: i64,
    head: &str,
) -> Result<Option<Badge>, AppError> {
    let head = head.to_owned();
    Ok(
        pipelines::at_commits(conn, repo_id, std::slice::from_ref(&head))
            .await?
            .remove(&head),
    )
}

pub fn pull_target(row: &Current, head: &str, actor: Option<i64>) -> Target {
    Target {
        refname: format!("refs/pull/{}/head", row.number),
        sha: head.to_owned(),
        pull: Some(row.id),
        trigger: Trigger::PullRequest,
        actor,
    }
}

fn is_current(head: &str, base: Option<&str>, tips: &Tips) -> bool {
    tips.source.as_ref().map(Sha::as_str) == Some(head)
        && tips.target.is_some()
        && tips.target.as_ref().map(Sha::as_str) == base
}

async fn catch_up(
    conn: &mut PgConnection,
    store: &Store,
    repo: &Repo,
    row: &Current,
    tips: Tips,
    actor: Option<i64>,
) -> Result<Option<Sha>, AppError> {
    let (Some(source), Some(target)) = (tips.source, tips.target) else {
        pulls::decline(conn, repo.id, row.id, actor).await?;
        tracing::info!(
            repo = repo.id,
            pull = row.number,
            "pull request declined: its source or target branch is gone"
        );
        return Ok(None);
    };
    let moved = source.as_str() != row.head_sha;
    if moved {
        let old = Sha::parse(&row.head_sha);
        let push = store
            .track(&repo.owner, &repo.name, row.number, old.as_ref(), &source)
            .await?;
        let updated = Event::Updated {
            from: row.head_sha.clone(),
            to: source.as_str().to_owned(),
            added: push.added,
            forced: push.forced,
        };
        pulls::set_head(conn, repo.id, row, actor, source.as_str(), &updated).await?;
    }
    if moved || row.base_sha.as_deref() != Some(target.as_str()) {
        let snapshot = store
            .snapshot(&repo.owner, &repo.name, &target, &source)
            .await?;
        pulls::save_snapshot(
            conn,
            row.id,
            Snapshot {
                base_sha: snapshot.base.as_str(),
                merge_base_sha: snapshot.merge_base.as_ref().map(Sha::as_str),
                ahead: snapshot.ahead,
                mergeability: &snapshot.mergeability,
            },
        )
        .await?;
    }
    Ok(moved.then_some(source))
}

#[must_use]
pub fn facts(
    pull: &Pull,
    rules: &[Rule],
    conditions: &[Condition],
    ci: Option<(i64, PipelineStatus)>,
) -> Option<Facts> {
    let voters: Vec<&Reviewer> = pull
        .summary
        .reviewers
        .iter()
        .filter(|reviewer| pull.voters.contains(&reviewer.username))
        .collect();
    let count = |state| {
        let found = voters
            .iter()
            .filter(|reviewer| reviewer.state == state)
            .count();
        u32::try_from(found).unwrap_or(u32::MAX)
    };
    let approved: Vec<&str> = voters
        .iter()
        .filter(|reviewer| reviewer.state == ReviewState::Approved)
        .map(|reviewer| reviewer.username.as_str())
        .collect();
    let target = format!("refs/heads/{}", pull.summary.target);
    Some(Facts {
        approvals: count(ReviewState::Approved),
        needs_work: count(ReviewState::NeedsWork),
        open_tasks: u32::try_from(pull.summary.tasks.open).unwrap_or(u32::MAX),
        draft: pull.summary.draft,
        mergeability: pull.mergeability()?,
        default_reviewers: quotas(
            conditions,
            &pull.summary.source,
            &pull.summary.target,
            pull.summary.author.as_deref(),
            &approved,
        ),
        target_read_only: applicable(rules, &target).contains(&Restriction::ReadOnly),
        ci,
    })
}

pub async fn defaults(
    conn: &mut PgConnection,
    repo_id: i64,
    source: &str,
    target: &str,
    author: Option<i64>,
) -> Result<Vec<Reader>, AppError> {
    let names: Vec<String> = default_reviewers::conditions(&mut *conn, repo_id)
        .await?
        .iter()
        .filter(|condition| condition.applies(source, target))
        .flat_map(|condition| condition.reviewers.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let readers = repos::readers(conn, repo_id, &names).await?;
    Ok(readers
        .into_iter()
        .filter(|reader| Some(reader.id) != author)
        .collect())
}

pub async fn add_defaults(
    conn: &mut PgConnection,
    repo_id: i64,
    row: &Current,
    target: &str,
    actor: i64,
) -> Result<(), AppError> {
    let readers = defaults(&mut *conn, repo_id, &row.source, target, row.author_id).await?;
    pulls::add_reviewers(conn, repo_id, row.id, actor, &readers).await?;
    Ok(())
}

fn signer(user: &User) -> Signer {
    Signer {
        name: if user.display_name.trim().is_empty() {
            user.username.clone()
        } else {
            user.display_name.clone()
        },
        email: user.email.clone(),
    }
}

fn failed(check: &Check) -> String {
    match check {
        Check::Approvals { have, need } => format!("{have} of {need} approvals"),
        Check::Tasks { open } => format!("{open} open tasks"),
        Check::NeedsWork { count } => format!("{count} reviewers marked needs work"),
        Check::DefaultReviewers { have, need, .. } => {
            format!("{have} of {need} default reviewers approved")
        }
        Check::Ci { pipeline: None, .. } => "no pipeline has run on the head commit".to_owned(),
        Check::Ci {
            pipeline: Some(id),
            status,
        } => format!(
            "pipeline #{id} {}",
            match status {
                Some(PipelineStatus::Queued) => "is queued",
                Some(PipelineStatus::Running) => "is running",
                Some(PipelineStatus::Failed) => "failed",
                Some(PipelineStatus::Canceled) => "was canceled",
                Some(PipelineStatus::Succeeded) | None => "succeeded",
            }
        ),
        Check::ReadOnly => "the target branch is read-only for you".to_owned(),
        Check::Conflicts => "the merge has conflicts".to_owned(),
        Check::Draft => "the pull request is a draft".to_owned(),
    }
}

fn conflict(code: &'static str, message: impl Into<String>) -> AppError {
    AppError::Conflict {
        code,
        message: message.into(),
    }
}

fn passes(
    rules: Rules,
    pull: &Pull,
    branch_rules: &[Rule],
    conditions: &[Condition],
    ci: Option<Badge>,
) -> Result<(), AppError> {
    let facts = facts(
        pull,
        branch_rules,
        conditions,
        ci.map(|ci| (ci.id, ci.status)),
    )
    .ok_or_else(|| AppError::internal("an open pull request has no snapshot"))?;
    let blocked: Vec<String> = checks(&rules, &facts)
        .into_iter()
        .filter(|outcome| !outcome.passed)
        .map(|outcome| failed(&outcome.check))
        .collect();
    if blocked.is_empty() {
        Ok(())
    } else {
        Err(conflict(
            "checks_failed",
            format!("merge checks failed: {}", blocked.join(", ")),
        ))
    }
}

fn default_message(row: &Current, strategy: Strategy) -> String {
    let number = row.number;
    match strategy {
        Strategy::Squash if row.body.trim().is_empty() => format!("{} (#{number})", row.title),
        Strategy::Squash => format!("{} (#{number})\n\n{}", row.title, row.body),
        Strategy::Merge | Strategy::FastForward => format!(
            "Merge pull request #{number} from {}\n\n{}",
            row.source, row.title
        ),
    }
}

fn refused(err: kibotos_git::Error) -> AppError {
    match err {
        kibotos_git::Error::Conflicted(paths) => conflict(
            "conflicted",
            format!("the merge conflicts in {}", paths.join(", ")),
        ),
        kibotos_git::Error::NotFastForward => conflict(
            "not_fast_forward",
            "the target has commits the source lacks; merge or squash instead",
        ),
        kibotos_git::Error::RefMoved => conflict(
            "target_moved",
            "the target branch moved during the merge; reload and try again",
        ),
        err => err.into(),
    }
}

pub async fn merge(
    db: &PgPool,
    store: &Store,
    slots: &Semaphore,
    repo: &Repo,
    rules: Rules,
    order: Order,
) -> Result<(Pull, Option<String>), AppError> {
    let (number, merger) = (order.number, &order.merger);
    refresh(db, store, slots, repo, number, None).await?;
    let _slot = slots.acquire().await.map_err(AppError::internal)?;
    let mut tx = db.begin().await?;
    let row = pulls::lock(&mut tx, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    if row.state != PullState::Open {
        return Err(conflict("not_open", "the pull request is not open"));
    }
    let tips = store
        .tips(&repo.owner, &repo.name, &row.source, &row.target)
        .await?;
    if row.head_sha != order.head || tips.source.as_ref().map(Sha::as_str) != Some(&row.head_sha) {
        return Err(conflict(
            "head_moved",
            "the source branch moved since you loaded the pull request; review the new commits first",
        ));
    }
    let (Some(base), Some(base_sha)) = (tips.target, row.base_sha.as_deref()) else {
        return Err(conflict("target_moved", "the target branch is gone"));
    };
    if base.as_str() != base_sha {
        return Err(conflict(
            "target_moved",
            "the target branch moved; reload and try again",
        ));
    }
    let branch_rules = branch_permissions::rules(&mut tx, repo.id, Some(merger.id)).await?;
    let conditions = default_reviewers::conditions(&mut tx, repo.id).await?;
    let ci = head_pipeline(&mut tx, repo.id, &row.head_sha).await?;
    let pull = pulls::find(db, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    passes(rules, &pull, &branch_rules, &conditions, ci)?;
    let author = match (order.strategy, row.author_id) {
        (Strategy::Squash, Some(id)) => users::by_id(db, id)
            .await?
            .unwrap_or_else(|| merger.clone()),
        _ => merger.clone(),
    };
    let message = order
        .message
        .clone()
        .unwrap_or_else(|| default_message(&row, order.strategy));
    let head =
        Sha::parse(&row.head_sha).ok_or_else(|| AppError::internal("stored head is not a sha"))?;
    let tip = store
        .merge(
            &repo.owner,
            &repo.name,
            MergeRequest {
                target: row.target.clone(),
                base: base.clone(),
                head: head.clone(),
                strategy: order.strategy,
                message,
                author: signer(&author),
                committer: signer(merger),
            },
        )
        .await
        .map_err(refused)?;
    record(tx, repo, &row, merger.id, order.strategy, &tip).await?;
    let note = if order.delete_source {
        delete_source(db, store, repo, &row, merger.id, &head, &branch_rules).await?
    } else {
        None
    };
    let deleted = (order.delete_source && note.is_none()).then_some(&head);
    for line in hook::moved(
        db,
        store,
        repo,
        merger.id,
        &moves(&row, &base, &tip, deleted),
    )
    .await
    {
        tracing::warn!(repo = repo.id, pull = number, %line, "merge side effect failed");
    }
    let pull = pulls::find(db, repo.id, number)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok((pull, note))
}

async fn record(
    mut tx: Transaction<'_, Postgres>,
    repo: &Repo,
    row: &Current,
    merger: i64,
    strategy: Strategy,
    tip: &Sha,
) -> Result<(), AppError> {
    let recorded = async {
        pulls::mark_merged(&mut tx, repo.id, row.id, merger, strategy, tip.as_str()).await?;
        tx.commit().await?;
        Ok::<_, AppError>(())
    }
    .await;
    if let Err(err) = recorded {
        tracing::error!(repo = repo.id, pull = row.number, sha = tip.as_str(), %err, "target moved but the merge was not recorded");
        return Err(err);
    }
    tracing::info!(
        repo = repo.id,
        pull = row.number,
        by = merger,
        strategy = strategy.as_str(),
        sha = tip.as_str(),
        "pull request merged"
    );
    Ok(())
}

fn moves(row: &Current, base: &Sha, tip: &Sha, deleted: Option<&Sha>) -> Vec<RefUpdate> {
    let target = (tip != base).then(|| RefUpdate {
        old: Some(base.as_str().to_owned()),
        new: Some(tip.as_str().to_owned()),
        name: format!("refs/heads/{}", row.target),
    });
    let source = deleted.map(|head| RefUpdate {
        old: Some(head.as_str().to_owned()),
        new: None,
        name: format!("refs/heads/{}", row.source),
    });
    target.into_iter().chain(source).collect()
}

async fn delete_source(
    db: &PgPool,
    store: &Store,
    repo: &Repo,
    row: &Current,
    merger: i64,
    head: &Sha,
    rules: &[Rule],
) -> Result<Option<String>, AppError> {
    let kept = |reason: &str| Some(format!("{} was kept: {reason}", row.source));
    if row.source == repo.default_branch {
        return Ok(kept("it is the default branch"));
    }
    let source = format!("refs/heads/{}", row.source);
    if let Some(rule) = rules.iter().find(|rule| {
        !rule.exempt
            && matches!(rule.kind, Restriction::ReadOnly | Restriction::NoDeletes)
            && rule.matcher.matches(&source)
    }) {
        return Ok(kept(&format!(
            "branch permission {} prevents deleting it",
            rule.matcher
        )));
    }
    let mut tx = db.begin().await?;
    if pulls::other_open_from(&mut tx, repo.id, &row.source, row.id).await? {
        return Ok(kept("another open pull request uses it"));
    }
    let mut retargeted = Vec::new();
    for stacked in pulls::lock_open_into(&mut tx, repo.id, &row.source).await? {
        if stacked.source == row.target {
            return Ok(kept(&format!(
                "pull request #{} into it comes from {}",
                stacked.number, row.target
            )));
        }
        let retarget = Change {
            target: Some(&row.target),
            ..Change::default()
        };
        match pulls::update(&mut tx, repo.id, merger, &stacked, retarget).await {
            Err(kibotos_db::Error::PullExists) => {
                return Ok(kept(&format!(
                    "pull request #{} into it can't move to {}, which already has an open pull request from {}",
                    stacked.number, row.target, stacked.source
                )));
            }
            moved => moved?,
        }
        add_defaults(&mut tx, repo.id, &stacked, &row.target, merger).await?;
        retargeted.push(stacked.number);
    }
    if !store
        .delete_branch(&repo.owner, &repo.name, &row.source, head)
        .await?
    {
        return Ok(kept("it moved since the merge"));
    }
    if let Err(err) = tx.commit().await {
        tracing::error!(repo = repo.id, pull = row.number, branch = %row.source, ?retargeted, %err, "source branch deleted but its stacked pull requests were not retargeted");
        return Err(err.into());
    }
    tracing::info!(repo = repo.id, pull = row.number, branch = %row.source, ?retargeted, "source branch deleted");
    Ok(None)
}

pub async fn on_push(
    db: &PgPool,
    store: &Store,
    slots: &Semaphore,
    repo: &Repo,
    actor: Option<i64>,
    updates: &[RefUpdate],
) -> Vec<String> {
    let (mut moved, mut deleted) = (Vec::new(), Vec::new());
    for update in updates {
        if let Some(branch) = update.name.strip_prefix("refs/heads/") {
            let list = if update.new.is_some() {
                &mut moved
            } else {
                &mut deleted
            };
            list.push(branch.to_owned());
        }
    }
    if moved.is_empty() && deleted.is_empty() {
        return Vec::new();
    }
    let numbers = match pulls::touched_by_push(db, repo.id, &moved, &deleted).await {
        Ok(numbers) => numbers,
        Err(err) => {
            return vec![format!(
                "warning: could not find the pull requests of this push: {err}"
            )];
        }
    };
    let mut lines = Vec::new();
    for number in numbers {
        if let Err(err) = refresh(db, store, slots, repo, number, actor).await {
            let reason = err
                .source()
                .map_or_else(|| err.to_string(), ToString::to_string);
            lines.push(format!(
                "warning: pull request #{number} was not updated: {reason}"
            ));
        }
    }
    lines
}
