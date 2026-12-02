use std::collections::HashMap;
use std::error::Error as _;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use kibotos_core::ci::{self, ConfigError, On, Trigger};
use kibotos_db::jobs::{self, CHANNEL};
use kibotos_db::pipelines::{self, NewPipeline, Plan};
use kibotos_db::repos::Repo;
use kibotos_git::{Body, Node, Rev, Store, TreePath};
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::broadcast;
use tokio_util::sync::{CancellationToken, WaitForCancellationFuture};

use crate::error::AppError;
use crate::hook::RefUpdate;

const MAX_PUSHED: usize = 20;
const REAP_EVERY: Duration = Duration::from_secs(15);
const RELISTEN_AFTER: Duration = Duration::from_secs(1);
const STREAMS: usize = 512;
const ANONYMOUS_STREAMS: usize = STREAMS / 2;
const VIEWER_STREAMS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub refname: String,
    pub sha: String,
    pub pull: Option<i64>,
    pub trigger: Trigger,
    pub actor: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enqueued {
    Queued(i64),
    Invalid(i64),
    Exists,
    NoConfig,
    NoJobs,
}

async fn config(
    store: &Store,
    repo: &Repo,
    sha: &str,
) -> Result<Option<Result<String, Vec<ConfigError>>>, AppError> {
    let rev = Rev::parse(sha).ok_or_else(|| AppError::internal("a pipeline sha is not a sha"))?;
    let path = TreePath::parse(ci::FILE).ok_or_else(|| AppError::internal("bad config path"))?;
    let refuse = |message: &str| {
        Ok(Some(Err(vec![ConfigError {
            line: None,
            column: None,
            path: String::new(),
            message: message.to_owned(),
        }])))
    };
    match store.node(&repo.owner, &repo.name, &rev, &path).await {
        Err(kibotos_git::Error::NoPath(_)) => Ok(None),
        Err(err) => Err(err.into()),
        Ok(Node::Blob {
            size,
            body: Body::Text(text),
            ..
        }) if usize::try_from(size).is_ok_and(|size| size <= ci::MAX_FILE) => Ok(Some(Ok(text))),
        Ok(Node::Blob {
            body: Body::Text(_) | Body::Large,
            ..
        }) => refuse("the file is over 64 KiB"),
        Ok(Node::Blob { .. }) => refuse("the file is not UTF-8 text"),
        Ok(Node::Tree { .. }) => refuse(".kibotos-ci.yml is a directory"),
    }
}

pub async fn enqueue(
    db: &PgPool,
    store: &Store,
    repo: &Repo,
    target: &Target,
) -> Result<Enqueued, AppError> {
    let on = target
        .refname
        .strip_prefix("refs/heads/")
        .map_or(On::PullRequest, On::Branch);
    let Some(text) = config(store, repo, &target.sha).await? else {
        return Ok(Enqueued::NoConfig);
    };
    let config = text.and_then(|text| ci::parse(&text));
    let selected = match &config {
        Ok(config) => ci::select(config, on).map_err(|err| vec![err]),
        Err(errors) => Err(errors.clone()),
    };
    let plan = match &selected {
        Ok(jobs) if jobs.is_empty() => return Ok(Enqueued::NoJobs),
        Ok(jobs) => Plan::Jobs(jobs),
        Err(errors) => Plan::Invalid(errors),
    };
    let created = pipelines::create(
        db,
        NewPipeline {
            repo_id: repo.id,
            pr_id: target.pull,
            refname: &target.refname,
            commit_sha: &target.sha,
            trigger: target.trigger,
            actor_id: target.actor,
            plan,
        },
    )
    .await?;
    let enqueued = match (created, plan) {
        (None, _) => Enqueued::Exists,
        (Some(id), Plan::Jobs(_)) => Enqueued::Queued(id),
        (Some(id), Plan::Invalid(_)) => Enqueued::Invalid(id),
    };
    if let Enqueued::Queued(id) | Enqueued::Invalid(id) = enqueued {
        tracing::info!(repo = repo.id, pipeline = id, refname = %target.refname, sha = %target.sha, trigger = target.trigger.as_str(), "pipeline created");
    }
    Ok(enqueued)
}

pub async fn enqueue_logged(db: &PgPool, store: &Store, repo: &Repo, target: &Target) {
    if let Err(err) = enqueue(db, store, repo, target).await {
        let reason = err
            .source()
            .map_or_else(|| err.to_string(), ToString::to_string);
        tracing::warn!(repo = repo.id, refname = %target.refname, sha = %target.sha, %reason, "pipeline not created");
    }
}

pub async fn on_push(
    db: &PgPool,
    store: &Store,
    repo: &Repo,
    actor: Option<i64>,
    updates: &[RefUpdate],
) -> Vec<String> {
    let mut lines = Vec::new();
    let pushed = updates.iter().filter_map(|update| {
        let branch = update.name.strip_prefix("refs/heads/")?;
        Some((branch, update.new.as_ref()?))
    });
    for (branch, sha) in pushed.take(MAX_PUSHED) {
        let target = Target {
            refname: format!("refs/heads/{branch}"),
            sha: sha.clone(),
            pull: None,
            trigger: Trigger::Push,
            actor,
        };
        match enqueue(db, store, repo, &target).await {
            Ok(Enqueued::Queued(id)) => lines.push(format!("pipeline #{id} queued for {branch}")),
            Ok(Enqueued::Invalid(id)) => lines.push(format!(
                "pipeline #{id} failed for {branch}: {} has errors",
                ci::FILE
            )),
            Ok(Enqueued::Exists | Enqueued::NoConfig | Enqueued::NoJobs) => {}
            Err(err) => {
                let reason = err
                    .source()
                    .map_or_else(|| err.to_string(), ToString::to_string);
                lines.push(format!("warning: no pipeline for {branch}: {reason}"));
            }
        }
    }
    lines
}

pub async fn reap(db: PgPool, stop: CancellationToken) {
    let mut every = tokio::time::interval(REAP_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            _ = every.tick() => {}
        }
        match jobs::reap(&db).await {
            Ok(0) => {}
            Ok(reaped) => tracing::info!(reaped, "jobs with expired leases settled"),
            Err(err) => tracing::warn!(%err, "reaping expired leases failed"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Job(i64),
    Reread,
}

#[derive(Clone)]
pub struct Hub {
    sender: broadcast::Sender<Signal>,
    stop: CancellationToken,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            sender: broadcast::channel(1024).0,
            stop: CancellationToken::new(),
        }
    }
}

impl Hub {
    pub fn subscribe(&self) -> broadcast::Receiver<Signal> {
        self.sender.subscribe()
    }

    pub fn stopped(&self) -> WaitForCancellationFuture<'_> {
        self.stop.cancelled()
    }

    pub fn start(&self, db: PgPool, server: CancellationToken) {
        let (sender, stop) = (self.sender.clone(), self.stop.clone());
        tokio::spawn({
            let stop = stop.clone();
            async move {
                server.cancelled().await;
                stop.cancel();
            }
        });
        tokio::spawn(async move {
            while !stop.is_cancelled() {
                if let Err(err) = listen(&db, &sender, &stop).await {
                    tracing::warn!(%err, "listening for job updates failed; retrying");
                    let _ = sender.send(Signal::Reread);
                    tokio::select! {
                        () = stop.cancelled() => {}
                        () = tokio::time::sleep(RELISTEN_AFTER) => {}
                    }
                }
            }
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Viewer {
    User(i64),
    Anonymous(IpAddr),
}

#[derive(Default)]
struct Open {
    total: usize,
    anonymous: usize,
    viewers: HashMap<Viewer, usize>,
}

#[derive(Clone, Default)]
pub struct Streams(Arc<Mutex<Open>>);

pub struct StreamPermit {
    streams: Streams,
    viewer: Viewer,
}

impl Streams {
    fn lock(&self) -> MutexGuard<'_, Open> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn open(&self, viewer: Viewer) -> Option<StreamPermit> {
        let anonymous = matches!(viewer, Viewer::Anonymous(_));
        let mut open = self.lock();
        let mine = open.viewers.get(&viewer).copied().unwrap_or(0);
        if open.total >= STREAMS
            || mine >= VIEWER_STREAMS
            || (anonymous && open.anonymous >= ANONYMOUS_STREAMS)
        {
            return None;
        }
        open.total += 1;
        open.anonymous += usize::from(anonymous);
        open.viewers.insert(viewer, mine + 1);
        Some(StreamPermit {
            streams: self.clone(),
            viewer,
        })
    }
}

impl Drop for StreamPermit {
    fn drop(&mut self) {
        let mut open = self.streams.lock();
        open.total -= 1;
        open.anonymous -= usize::from(matches!(self.viewer, Viewer::Anonymous(_)));
        if let Some(mine) = open.viewers.get_mut(&self.viewer) {
            *mine -= 1;
            if *mine == 0 {
                open.viewers.remove(&self.viewer);
            }
        }
    }
}

async fn listen(
    db: &PgPool,
    sender: &broadcast::Sender<Signal>,
    stop: &CancellationToken,
) -> Result<(), sqlx::Error> {
    let mut listener = PgListener::connect_with(db).await?;
    listener.listen(CHANNEL).await?;
    let _ = sender.send(Signal::Reread);
    loop {
        let notification = tokio::select! {
            () = stop.cancelled() => return Ok(()),
            notification = listener.try_recv() => notification?,
        };
        let signal = notification
            .and_then(|notification| notification.payload().parse().ok())
            .map_or(Signal::Reread, Signal::Job);
        let _ = sender.send(signal);
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn anonymous(n: u32) -> Viewer {
        Viewer::Anonymous(IpAddr::V4(Ipv4Addr::from(n)))
    }

    #[test]
    fn anonymous_viewers_leave_signed_in_users_half_the_live_logs() {
        let streams = Streams::default();
        let one: Vec<StreamPermit> = (0..VIEWER_STREAMS)
            .map_while(|_| streams.open(anonymous(1)))
            .collect();
        assert_eq!(one.len(), VIEWER_STREAMS);
        assert!(
            streams.open(anonymous(1)).is_none(),
            "one address is capped"
        );
        let many: Vec<StreamPermit> = (2..).map_while(|n| streams.open(anonymous(n))).collect();
        assert_eq!(one.len() + many.len(), ANONYMOUS_STREAMS);
        let users: Vec<StreamPermit> = (0..)
            .map_while(|id| streams.open(Viewer::User(id / 8)))
            .collect();
        assert_eq!(users.len(), STREAMS - ANONYMOUS_STREAMS);
        assert!(
            streams.open(Viewer::User(9999)).is_none(),
            "the server is full"
        );
        drop(one);
        assert!(
            streams.open(anonymous(1)).is_some(),
            "closing frees the slots"
        );
    }

    #[test]
    fn one_user_is_capped_and_closed_streams_count_down() {
        let streams = Streams::default();
        let held: Vec<StreamPermit> = (0..VIEWER_STREAMS)
            .map_while(|_| streams.open(Viewer::User(1)))
            .collect();
        assert_eq!(held.len(), VIEWER_STREAMS);
        assert!(streams.open(Viewer::User(1)).is_none());
        assert!(streams.open(Viewer::User(2)).is_some());
        drop(held);
        assert!(streams.open(Viewer::User(1)).is_some());
        assert_eq!(streams.lock().total, 0, "every permit was returned");
    }
}
