mod client;
mod docker;
mod job;
mod process;

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, ValueEnum};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing_subscriber::EnvFilter;

use crate::client::Client;
use crate::docker::Docker;
use crate::job::Executor;

const MAX_BACKOFF: Duration = Duration::from_mins(1);
const SWEEP_EVERY: Duration = Duration::from_mins(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Kind {
    Docker,
    Process,
}

#[derive(Parser)]
#[command(name = "kibotos-runner", version, about = "Runs kibotos CI jobs")]
struct Config {
    /// Base URL of the kibotos server
    #[arg(long, env = "KIBOTOS_SERVER_URL")]
    server_url: String,
    /// A kbr_ token from Admin › Runners or `kibotos runner-token create`
    #[arg(long, env = "KIBOTOS_RUNNER_TOKEN", hide_env_values = true)]
    token: String,
    #[arg(
        long,
        env = "KIBOTOS_RUNNER_CONCURRENCY",
        default_value_t = 2,
        value_parser = clap::value_parser!(u32).range(1..=64)
    )]
    concurrency: u32,
    #[arg(
        long,
        env = "KIBOTOS_RUNNER_POLL_SECS",
        default_value_t = 5,
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    poll_secs: u64,
    /// docker runs each job in a container on `DOCKER_HOST`; process runs it as this user, unisolated
    #[arg(long, env = "KIBOTOS_RUNNER_EXECUTOR", value_enum, default_value_t = Kind::Docker)]
    executor: Kind,
    /// Memory per job container, like 512m or 2g
    #[arg(long, env = "KIBOTOS_RUNNER_MEMORY", default_value = "2g", value_parser = bytes)]
    memory: i64,
    #[arg(long, env = "KIBOTOS_RUNNER_CPUS", default_value_t = 2.0, value_parser = cpus)]
    cpus: f64,
}

fn bytes(text: &str) -> Result<i64, String> {
    let lower = text.trim().to_ascii_lowercase();
    let (digits, unit) = match lower.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => lower.split_at(at),
        None => (lower.as_str(), ""),
    };
    let shift = match unit.trim_end_matches(['b', 'i']) {
        "" => 0,
        "k" => 10,
        "m" => 20,
        "g" => 30,
        _ => return Err(format!("{text} is not a size like 512m or 2g")),
    };
    let value: i64 = digits
        .parse()
        .map_err(|_| format!("{text} is not a size like 512m or 2g"))?;
    let size = value
        .checked_mul(1 << shift)
        .ok_or_else(|| format!("{text} is too large"))?;
    if size < 6 << 20 {
        return Err("memory must be at least 6m".to_owned());
    }
    Ok(size)
}

fn cpus(text: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(value) if value > 0.0 && value <= 1024.0 => Ok(value),
        _ => Err(format!("{text} is not a CPU count above 0")),
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let config = Config::parse();
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        tracing::debug!("a TLS provider was already installed");
    }
    let client = Client::new(&config.server_url, config.token.clone())?;
    let executor = match config.executor {
        Kind::Docker => {
            let label = Sha256::digest(config.token.as_bytes()).iter().take(6).fold(
                String::new(),
                |mut label, byte| {
                    let _ = write!(label, "{byte:02x}");
                    label
                },
            );
            let docker = Docker::connect(label, config.memory, config.cpus)
                .context("connecting to the container engine on DOCKER_HOST")?;
            let swept = docker
                .sweep()
                .await
                .context("listing leftover job containers")?;
            if swept > 0 {
                tracing::info!(swept, "removed leftover job containers");
            }
            tokio::spawn(sweep(docker.clone()));
            Executor::Docker(docker)
        }
        Kind::Process => {
            tracing::warn!(
                "the process executor runs jobs as this user with no isolation; use it only for development"
            );
            Executor::Process
        }
    };

    let (stop, kill) = (CancellationToken::new(), CancellationToken::new());
    tokio::spawn(signals(stop.clone(), kill.clone()));
    let slots = Arc::new(Semaphore::new(config.concurrency as usize));
    let jobs = TaskTracker::new();
    let poll = Duration::from_secs(config.poll_secs);
    let mut backoff = poll;
    let mut refused = None;
    tracing::info!(server = %config.server_url, concurrency = config.concurrency, "runner started");
    loop {
        let slot = tokio::select! {
            () = stop.cancelled() => break,
            slot = slots.clone().acquire_owned() => slot?,
        };
        let wait = match client.claim().await {
            Ok(Some(claim)) => {
                backoff = poll;
                let (client, executor, kill) = (client.clone(), executor.clone(), kill.clone());
                jobs.spawn(async move {
                    job::run(client, executor, claim, kill).await;
                    drop(slot);
                });
                continue;
            }
            Ok(None) => poll,
            Err(err) if err.refused() => {
                refused = Some(err);
                break;
            }
            Err(err) => {
                tracing::warn!(%err, retry_in = ?backoff, "claiming failed");
                let wait = backoff;
                backoff = (backoff * 2).min(MAX_BACKOFF);
                wait
            }
        };
        drop(slot);
        tokio::select! {
            () = stop.cancelled() => break,
            () = tokio::time::sleep(wait) => {}
        }
    }
    jobs.close();
    if !jobs.is_empty() {
        tracing::info!(
            running = jobs.len(),
            "waiting for running jobs; signal again to stop them"
        );
    }
    jobs.wait().await;
    tracing::info!("stopped");
    match refused {
        Some(err) => Err(anyhow::Error::new(err)
            .context("the server refused to hand this runner jobs; check KIBOTOS_RUNNER_TOKEN and KIBOTOS_SERVER_URL")),
        None => Ok(()),
    }
}

async fn sweep(docker: Docker) {
    let mut every =
        tokio::time::interval_at(tokio::time::Instant::now() + SWEEP_EVERY, SWEEP_EVERY);
    loop {
        every.tick().await;
        match docker.sweep().await {
            Ok(0) => {}
            Ok(swept) => tracing::info!(swept, "removed job containers past their deadline"),
            Err(err) => tracing::warn!(%err, "listing leftover job containers failed"),
        }
    }
}

async fn signals(stop: CancellationToken, kill: CancellationToken) {
    let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    else {
        tracing::error!("listening for SIGTERM failed");
        return;
    };
    for token in [stop, kill] {
        tokio::select! {
            _ = term.recv() => {}
            result = tokio::signal::ctrl_c() => {
                if let Err(err) = result {
                    tracing::error!(%err, "listening for ctrl-c failed");
                    return;
                }
            }
        }
        token.cancel();
        tracing::info!("shutting down");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_with_binary_units() {
        assert_eq!(bytes("2g"), Ok(2 << 30));
        assert_eq!(bytes("512M"), Ok(512 << 20));
        assert_eq!(bytes("2GiB"), Ok(2 << 30));
        assert_eq!(bytes("1048576000"), Ok(1_048_576_000));
        for bad in ["", "x", "2t", "1k", "-1g"] {
            assert!(bytes(bad).is_err(), "{bad}");
        }
        assert!(cpus("0").is_err() && cpus("0.5").is_ok());
    }
}
