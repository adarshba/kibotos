use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, bail};
use kibotos_core::import::{ImportStatus, ImportVia};
use kibotos_db::imports::{self, NewJob};
use kibotos_import::map::redact;
use kibotos_import::{Client, Engine, Limits, Request, Secret, preflight};
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::app::AppState;

const REAP_EVERY: Duration = Duration::from_secs(60);
const PROGRESS_EVERY: Duration = Duration::from_secs(2);

#[derive(Clone, Default)]
pub struct Imports {
    pub limits: Limits,
    pub tracker: TaskTracker,
    pub stop: CancellationToken,
}

impl Imports {
    pub fn spawn(
        &self,
        state: &AppState,
        client: Client,
        job: i64,
        owner: Option<i64>,
        request: Request,
    ) {
        let engine = Engine {
            db: state.db.clone(),
            store: state.repos.clone(),
            slots: state.git_slots.clone(),
            limits: self.limits,
        };
        let stop = self.stop.clone();
        self.tracker.spawn(async move {
            engine.run(client, job, owner, request, stop).await;
        });
    }
}

pub async fn reap(db: PgPool, stop: CancellationToken) {
    let mut every = tokio::time::interval(REAP_EVERY);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            _ = every.tick() => {}
        }
        match imports::reap(&db).await {
            Ok(0) => {}
            Ok(reaped) => tracing::info!(reaped, "imports without a heartbeat marked interrupted"),
            Err(err) => tracing::warn!(%err, "reaping stale imports failed"),
        }
    }
}

pub struct Cli<'a> {
    pub url: &'a str,
    pub token_file: &'a Path,
    pub project: &'a str,
    pub repo: Option<&'a str>,
}

fn read_token(path: &Path) -> anyhow::Result<String> {
    let meta = std::fs::metadata(path)
        .with_context(|| format!("reading the token file {}", path.display()))?;
    if meta.permissions().mode() & 0o077 != 0 {
        bail!(
            "the token file {} is readable by group or others; run chmod 600 on it",
            path.display()
        );
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading the token file {}", path.display()))?;
    Ok(text.trim_end_matches(['\r', '\n']).to_owned())
}

pub async fn cli(
    engine: Engine,
    args: Cli<'_>,
    stop: CancellationToken,
) -> anyhow::Result<ExitCode> {
    let db = engine.db.clone();
    let token = read_token(args.token_file)?;
    let secret = Secret::parse(&token).map_err(|err| anyhow::anyhow!("token: {err}"))?;
    let request = Request::parse(args.url, args.project, args.repo)
        .map_err(|err| anyhow::anyhow!("{}: {err}", err.field))?;
    let client = Client::new(request.base.clone(), secret)?;
    if let Err(refusal) = preflight(&client, &request).await {
        bail!("{}", redact(&refusal.to_string(), &token));
    }
    let job = imports::create(
        &db,
        NewJob {
            base_url: &request.base_url(),
            project: &request.project,
            repo: request.repo.as_deref(),
            via: ImportVia::Cli,
            created_by: None,
        },
    )
    .await?;
    eprintln!("import {} started", job.id);
    let progress = tokio::spawn({
        let db = db.clone();
        async move {
            let mut every = tokio::time::interval(PROGRESS_EVERY);
            loop {
                every.tick().await;
                if let Ok(Some(job)) = imports::find(&db, job.id).await {
                    eprintln!("{} of {} items done", job.progress.done, job.progress.total);
                }
            }
        }
    });
    let status = engine.run(client, job.id, None, request, stop).await;
    progress.abort();
    let mut page = 1;
    loop {
        let (items, more) = imports::items(&db, job.id, None, page).await?;
        for item in items {
            println!(
                "{}\t{}\t{}\t{}",
                item.kind.as_str(),
                item.key,
                item.status.as_str(),
                item.reason.unwrap_or_default()
            );
        }
        if !more {
            break;
        }
        page += 1;
    }
    let failed = imports::failed_items(&db, job.id).await?;
    let ended = imports::find(&db, job.id).await?;
    if let Some(error) = ended.and_then(|job| job.error) {
        eprintln!("import {} {}: {error}", job.id, status.as_str());
    } else {
        eprintln!(
            "import {} {}; {failed} items failed",
            job.id,
            status.as_str()
        );
    }
    Ok(if status == ImportStatus::Succeeded && failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;

    use super::*;

    #[test]
    fn a_token_file_readable_by_others_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("token");
        std::fs::write(&path, "abc\n").unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        let err = read_token(&path).unwrap_err().to_string();
        assert!(err.contains("readable by group or others"), "{err}");
        std::fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_token(&path).unwrap(), "abc");
        assert!(read_token(&dir.path().join("missing")).is_err());
    }
}
