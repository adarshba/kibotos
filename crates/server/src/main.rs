mod app;
mod error;
mod web;

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use kibotos_git::Store;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::app::AppState;

#[derive(Parser)]
#[command(name = "kibotos", version, about = "Self-hosted git forge")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Serve(ServeArgs),
    Migrate(DbArgs),
}

#[derive(Args)]
struct DbArgs {
    #[arg(long, env = "KIBOTOS_DATABASE_URL", hide_env_values = true)]
    database_url: String,
}

#[derive(Args)]
struct ServeArgs {
    #[command(flatten)]
    db: DbArgs,
    #[arg(long, env = "KIBOTOS_BIND", default_value = "127.0.0.1:3000")]
    bind: SocketAddr,
    #[arg(long, env = "KIBOTOS_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    match Cli::parse().command {
        Command::Serve(args) => serve(args).await,
        Command::Migrate(args) => migrate(args).await,
    }
}

async fn serve(args: ServeArgs) -> anyhow::Result<()> {
    let db = kibotos_db::connect(&args.db.database_url)
        .await
        .context("connecting to database")?;
    let repos = Store::open(&args.data_dir)
        .await
        .with_context(|| format!("opening data dir {}", args.data_dir.display()))?;
    let listener = TcpListener::bind(args.bind)
        .await
        .with_context(|| format!("binding {}", args.bind))?;
    tracing::info!(addr = %listener.local_addr()?, "listening");

    axum::serve(
        listener,
        app::router(AppState {
            db: db.clone(),
            repos,
        }),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    db.close().await;
    tracing::info!("stopped");
    Ok(())
}

async fn migrate(args: DbArgs) -> anyhow::Result<()> {
    let db = kibotos_db::connect(&args.database_url)
        .await
        .context("connecting to database")?;
    kibotos_db::migrate(&db)
        .await
        .context("running migrations")?;
    db.close().await;
    tracing::info!("migrations applied");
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
