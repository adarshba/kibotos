mod api;
mod app;
mod auth;
mod ci;
mod error;
mod git_http;
mod hook;
mod pull;
mod render;
mod ssh;
mod web;

use std::io::{BufRead, IsTerminal};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use kibotos_git::Store;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tracing_subscriber::EnvFilter;

use crate::api::SignupRequest;
use crate::app::{AppState, Signup};
use crate::auth::Passwords;
use crate::hook::{HookArgs, HookEnv};

const DRAIN: Duration = Duration::from_secs(30);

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
    #[command(subcommand)]
    RunnerToken(RunnerTokenCommand),
    #[command(hide = true)]
    Hook(HookArgs),
}

#[derive(Subcommand)]
enum AdminCommand {
    /// Create a user; the password is read from stdin, or prompted twice on a terminal
    CreateUser(CreateUserArgs),
}

#[derive(Subcommand)]
enum RunnerTokenCommand {
    /// Register a CI runner and print its token once
    Create(CreateRunnerArgs),
}

#[derive(Args)]
struct CreateRunnerArgs {
    #[command(flatten)]
    db: DbArgs,
    #[arg(long)]
    name: String,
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
    #[arg(long, env = "KIBOTOS_SSH_BIND", default_value = "127.0.0.1:2222")]
    ssh_bind: SocketAddr,
}

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    let command = Cli::parse().command;
    if let Command::Hook(args) = command {
        return Ok(hook::run(args).await);
    }
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();

    match command {
        Command::Serve(args) => serve(args).await,
        Command::Migrate(args) => migrate(args).await,
        Command::Openapi => {
            println!("{}", serde_json::to_string_pretty(&api::openapi())?);
            Ok(())
        }
        Command::Admin(AdminCommand::CreateUser(args)) => create_user(args).await,
        Command::RunnerToken(RunnerTokenCommand::Create(args)) => create_runner(args).await,
        Command::Hook(_) => unreachable!("hooks return above"),
    }
    .map(|()| ExitCode::SUCCESS)
}

async fn serve(args: ServeArgs) -> anyhow::Result<()> {
    let version = kibotos_git::version()
        .await
        .context("running `git --version`; kibotos needs git on PATH")?;
    tracing::info!(%version, "git found");
    let db = kibotos_db::connect(&args.db.database_url)
        .await
        .context("connecting to database")?;
    let repos = Store::open(&args.data_dir)
        .await
        .with_context(|| format!("opening data dir {}", args.data_dir.display()))?;
    let key = ssh::host_key(&args.data_dir).with_context(|| {
        format!(
            "loading the SSH host key under {}",
            args.data_dir.join("ssh").display()
        )
    })?;
    let listener = TcpListener::bind(args.bind)
        .await
        .with_context(|| format!("binding {}", args.bind))?;
    let ssh_listener = TcpListener::bind(args.ssh_bind)
        .await
        .with_context(|| format!("binding {} for ssh", args.ssh_bind))?;
    let ssh_addr = ssh_listener.local_addr()?;
    tracing::info!(addr = %listener.local_addr()?, "listening");
    tracing::info!(addr = %ssh_addr, "ssh listening");

    let secure = args
        .public_url
        .as_deref()
        .is_some_and(|url| url.starts_with("https://"));
    let hook = HookEnv {
        bin: std::env::current_exe().context("locating the kibotos binary for git hooks")?,
        database_url: args.db.database_url.clone(),
        data_dir: std::path::absolute(&args.data_dir)
            .context("resolving the data dir for git hooks")?,
    };
    let state = AppState::new(
        db.clone(),
        repos,
        args.signup,
        secure,
        hook,
        ssh_addr.port(),
    );

    let stop = CancellationToken::new();
    let sessions = TaskTracker::new();
    tokio::spawn({
        let stop = stop.clone();
        async move {
            shutdown().await;
            stop.cancel();
        }
    });
    state.hub.start(db.clone(), stop.clone());
    tokio::spawn(ci::reap(db.clone(), stop.clone()));
    let ssh = tokio::spawn(ssh::serve(
        ssh_listener,
        key,
        state.clone(),
        stop.clone(),
        sessions.clone(),
    ));
    let mut http = tokio::spawn(
        axum::serve(
            listener,
            app::router(state).into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(stop.clone().cancelled_owned())
        .into_future(),
    );
    tokio::select! {
        biased;
        () = stop.cancelled() => {}
        served = &mut http => {
            stop.cancel();
            served??;
            bail!("http server stopped");
        }
    }
    sessions.close();
    let drained = tokio::time::timeout(DRAIN, async {
        let (served, _) = tokio::join!(http, ssh);
        sessions.wait().await;
        served
    })
    .await;
    if let Ok(served) = drained {
        served??;
    } else {
        tracing::warn!("requests still running after 30 s; stopping anyway");
    }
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

async fn create_runner(args: CreateRunnerArgs) -> anyhow::Result<()> {
    let db = kibotos_db::connect(&args.db.database_url)
        .await
        .context("connecting to database")?;
    let created = api::create_runner(&db, &args.name, None).await;
    db.close().await;
    let (runner, token) = created?;
    tracing::info!(runner = runner.id, name = %runner.name, "runner created");
    println!("{token}");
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
