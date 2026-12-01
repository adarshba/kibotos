mod api;
mod app;
mod auth;
mod error;
mod web;

use std::io::{BufRead, IsTerminal};
use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use kibotos_git::Store;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use crate::api::SignupRequest;
use crate::app::{AppState, Signup};
use crate::auth::Passwords;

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
    /// Print the API spec as JSON
    Openapi,
    #[command(subcommand)]
    Admin(AdminCommand),
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Create a user; the password is read from stdin, or prompted twice on a terminal
    CreateUser(CreateUserArgs),
}

#[derive(Args)]
struct CreateUserArgs {
    #[command(flatten)]
    db: DbArgs,
    #[arg(long)]
    username: String,
    #[arg(long)]
    email: String,
    #[arg(long)]
    display_name: Option<String>,
    #[arg(long)]
    admin: bool,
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
    #[arg(long, env = "KIBOTOS_SIGNUP", value_enum, default_value_t = Signup::Closed)]
    signup: Signup,
    /// Base URL users reach the server at; https:// marks the session cookie Secure
    #[arg(long, env = "KIBOTOS_PUBLIC_URL")]
    public_url: Option<String>,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    match Cli::parse().command {
        Command::Serve(args) => serve(args).await,
        Command::Migrate(args) => migrate(args).await,
        Command::Openapi => {
            println!("{}", serde_json::to_string_pretty(&api::openapi())?);
            Ok(())
        }
        Command::Admin(AdminCommand::CreateUser(args)) => create_user(args).await,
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

    let secure = args
        .public_url
        .as_deref()
        .is_some_and(|url| url.starts_with("https://"));
    let state = AppState::new(db.clone(), repos, args.signup, secure);
    axum::serve(
        listener,
        app::router(state).into_make_service_with_connect_info::<SocketAddr>(),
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

async fn create_user(args: CreateUserArgs) -> anyhow::Result<()> {
    let password = read_password()?;
    let db = kibotos_db::connect(&args.db.database_url)
        .await
        .context("connecting to database")?;
    let request = SignupRequest {
        username: args.username,
        email: args.email,
        password,
        display_name: args.display_name,
    };
    let user = api::create_user(&db, &Passwords::new(), request, args.admin).await;
    db.close().await;
    let user = user?;
    tracing::info!(user = user.id, username = %user.username, admin = user.is_admin, "user created");
    Ok(())
}

fn read_password() -> anyhow::Result<String> {
    if std::io::stdin().is_terminal() {
        let first = rpassword::prompt_password("Password: ")?;
        let second = rpassword::prompt_password("Repeat password: ")?;
        if first != second {
            bail!("passwords do not match");
        }
        return Ok(first);
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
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
