use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use tokio::time::{self, MissedTickBehavior};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "kibotos-runner", version, about = "Runs kibotos CI jobs")]
struct Config {
    #[arg(long, env = "KIBOTOS_DATABASE_URL", hide_env_values = true)]
    database_url: String,
    #[arg(
        long,
        env = "KIBOTOS_RUNNER_POLL_SECS",
        default_value_t = 5,
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    poll_secs: u64,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let config = Config::parse();
    let db = kibotos_db::connect(&config.database_url)
        .await
        .context("connecting to database")?;

    let mut poll = time::interval(Duration::from_secs(config.poll_secs));
    poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let shutdown = shutdown();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            () = &mut shutdown => break,
            _ = poll.tick() => tracing::debug!("runner idle"),
        }
    }
    db.close().await;
    tracing::info!("stopped");
    Ok(())
}

async fn shutdown() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "listening for ctrl-c");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(%err, "listening for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = term => {}
    }
    tracing::info!("shutting down");
}
