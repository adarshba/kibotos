mod api;
mod app;
mod auth;
mod ci;
mod error;
mod git_http;
mod hook;
mod import;
mod outbound;
mod pull;
mod render;
mod ssh;
mod web;
mod webhook;

use std::io::{BufRead, IsTerminal};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use ipnet::IpNet;
use kibotos_db::Schema;
use kibotos_git::Store;
use sqlx::PgPool;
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
    #[command(subcommand)]
    Import(ImportCommand),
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

#[derive(Subcommand)]
enum ImportCommand {
    /// Import a Bitbucket Data Center project; prints a report and exits 1 if anything failed
    Bitbucket(BitbucketArgs),
}

#[derive(Args)]
struct BitbucketArgs {
    #[command(flatten)]
    db: DbArgs,
    #[arg(long, env = "KIBOTOS_DATA_DIR", default_value = "./data")]
    data_dir: PathBuf,
    /// Bitbucket base URL, such as `https://bitbucket.example.com`
    #[arg(long)]
    url: String,
    /// File holding a Bitbucket HTTP access token; must not be readable by group or others
    #[arg(long)]
    token_file: PathBuf,
    /// Bitbucket project key
    #[arg(long)]
    project: String,
    /// Import only this repository slug
    #[arg(long)]
    repo: Option<String>,
    #[command(flatten)]
    limits: ImportLimits,
}

#[derive(Args, Clone, Copy)]
struct ImportLimits {
    /// Seconds one repository's git fetch may take during an import
    #[arg(long, env = "KIBOTOS_IMPORT_GIT_TIMEOUT", value_parser = seconds, default_value = "1800")]
    import_git_timeout: Duration,
    /// Bytes one imported repository may hold on disk
    #[arg(long, env = "KIBOTOS_IMPORT_MAX_REPO_BYTES", default_value_t = 4 << 30)]
    import_max_repo_bytes: u64,
}

impl From<ImportLimits> for kibotos_import::Limits {
    fn from(limits: ImportLimits) -> Self {
        Self {
            git_timeout: limits.import_git_timeout,
            max_repo_bytes: limits.import_max_repo_bytes,
        }
    }
}

fn seconds(raw: &str) -> Result<Duration, std::num::ParseIntError> {
    raw.parse().map(Duration::from_secs)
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
    /// Networks webhooks may reach despite the private-address policy, comma-separated CIDRs
    #[arg(
        long,
        env = "KIBOTOS_WEBHOOK_ALLOW",
        value_parser = networks,
        default_value = "",
        hide_default_value = true
    )]
    webhook_allow: Arc<[IpNet]>,
    /// Reverse proxies whose X-Forwarded-For names the client, comma-separated CIDRs
    #[arg(
        long,
        env = "KIBOTOS_TRUSTED_PROXIES",
        value_parser = networks,
        default_value = "",
        hide_default_value = true
    )]
    trusted_proxies: Arc<[IpNet]>,
    #[command(flatten)]
    limits: ImportLimits,
}

fn networks(raw: &str) -> Result<Arc<[IpNet]>, ipnet::AddrParseError> {
    raw.split(',')
        .map(str::trim)
        .filter(|net| !net.is_empty())
        .map(str::parse)
        .collect()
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
    if let Command::Import(ImportCommand::Bitbucket(args)) = command {
        return import_bitbucket(args).await;
    }

    match command {
        Command::Serve(args) => serve(args).await,
        Command::Migrate(args) => migrate(args).await,
        Command::Openapi => {
            println!("{}", serde_json::to_string_pretty(&api::openapi())?);
            Ok(())
        }
        Command::Admin(AdminCommand::CreateUser(args)) => create_user(args).await,
        Command::RunnerToken(RunnerTokenCommand::Create(args)) => create_runner(args).await,
        Command::Hook(_) | Command::Import(_) => unreachable!("hooks and imports return above"),
    }
    .map(|()| ExitCode::SUCCESS)
}

fn app_state(args: ServeArgs, db: PgPool, repos: Store, ssh_port: u16) -> anyhow::Result<AppState> {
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
    let mut state = AppState::new(db, repos, args.signup, secure, hook, ssh_port);
    state.hooks = outbound::Outbound::new(args.webhook_allow);
    state.trusted_proxies = args.trusted_proxies;
    state.imports.limits = args.limits.into();
    Ok(state)
}

async fn serve(args: ServeArgs) -> anyhow::Result<()> {
    let version = kibotos_git::version()
        .await
        .context("running `git --version`; kibotos needs git on PATH")?;
    tracing::info!(%version, "git found");
    let db = connect_current(&args.db.database_url).await?;
    let repos = Store::open(&args.data_dir)
        .await
        .with_context(|| format!("opening data dir {}", args.data_dir.display()))?;
    let key = ssh::host_key(&args.data_dir).with_context(|| {
        format!(
            "loading the SSH host key under {}",
            args.data_dir.join("ssh").display()
        )
    })?;
    let signalled = shutdown()?;
    let listener = TcpListener::bind(args.bind)
        .await
        .with_context(|| format!("binding {}", args.bind))?;
    let ssh_listener = TcpListener::bind(args.ssh_bind)
        .await
        .with_context(|| format!("binding {} for ssh", args.ssh_bind))?;
    let ssh_addr = ssh_listener.local_addr()?;
    tracing::info!(addr = %listener.local_addr()?, "listening");
    tracing::info!(addr = %ssh_addr, "ssh listening");

    let state = app_state(args, db.clone(), repos, ssh_addr.port())?;
    let imports = state.imports.clone();

    let stop = CancellationToken::new();
    let sessions = TaskTracker::new();
    cancel_on(signalled, &stop);
    state.hub.start(db.clone(), stop.clone());
    tokio::spawn(ci::reap(db.clone(), stop.clone()));
    tokio::spawn(import::reap(db.clone(), stop.clone()));
    let deliveries = webhook::worker(db.clone(), state.hooks.clone(), stop.clone());
    tokio::spawn(deliveries);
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
    imports.stop.cancel();
    imports.tracker.close();
    let drained = tokio::time::timeout(DRAIN, async {
        let (served, _) = tokio::join!(http, ssh);
        sessions.wait().await;
        imports.tracker.wait().await;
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

async fn import_bitbucket(args: BitbucketArgs) -> anyhow::Result<ExitCode> {
    kibotos_git::version()
        .await
        .context("running `git --version`; the importer needs git on PATH")?;
    let db = connect_current(&args.db.database_url).await?;
    let store = Store::open(&args.data_dir)
        .await
        .with_context(|| format!("opening data dir {}", args.data_dir.display()))?;
    let stop = CancellationToken::new();
    let signalled = shutdown()?;
    cancel_on(signalled, &stop);
    let engine = kibotos_import::Engine {
        db: db.clone(),
        store,
        slots: Arc::new(tokio::sync::Semaphore::new(2)),
        limits: args.limits.into(),
    };
    let done = import::cli(
        engine,
        import::Cli {
            url: &args.url,
            token_file: &args.token_file,
            project: &args.project,
            repo: args.repo.as_deref(),
        },
        stop,
    )
    .await;
    db.close().await;
    done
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

async fn connect_current(url: &str) -> anyhow::Result<PgPool> {
    let db = kibotos_db::connect(url)
        .await
        .context("connecting to database")?;
    if let Err(err) = migrated(&db).await {
        db.close().await;
        return Err(err);
    }
    Ok(db)
}

async fn migrated(db: &PgPool) -> anyhow::Result<()> {
    match kibotos_db::schema(db)
        .await
        .context("reading the applied migrations")?
    {
        Schema::Current => Ok(()),
        Schema::Behind { pending } => bail!(
            "the database schema is out of date ({pending} pending); run `kibotos migrate` first"
        ),
        Schema::Ahead { newest } => {
            tracing::warn!(
                newest,
                "the database has migrations this binary does not know; going on anyway"
            );
            Ok(())
        }
    }
}

async fn create_user(args: CreateUserArgs) -> anyhow::Result<()> {
    let password = read_password()?;
    let db = connect_current(&args.db.database_url).await?;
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
    let db = connect_current(&args.db.database_url).await?;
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

fn cancel_on(signalled: impl Future<Output = ()> + Send + 'static, stop: &CancellationToken) {
    let cancel = stop.clone().drop_guard();
    tokio::spawn(async move {
        signalled.await;
        drop(cancel);
    });
}

#[cfg(unix)]
fn shutdown() -> anyhow::Result<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
    let mut terminate = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        tracing::info!("shutting down");
    })
}

#[cfg(not(unix))]
fn shutdown() -> anyhow::Result<impl Future<Output = ()>> {
    Ok(async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "listening for ctrl-c");
            std::future::pending::<()>().await;
        }
        tracing::info!("shutting down");
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allow(value: &str) -> Result<Arc<[IpNet]>, clap::Error> {
        let cli = Cli::try_parse_from([
            "kibotos",
            "serve",
            "--database-url",
            "postgres://localhost/kibotos",
            "--webhook-allow",
            value,
        ])?;
        let Command::Serve(args) = cli.command else {
            unreachable!("serve parses as serve");
        };
        Ok(args.webhook_allow)
    }

    #[sqlx::test]
    async fn serve_refuses_a_database_with_pending_migrations(db: PgPool) {
        let err = migrated(&db).await.unwrap_err();
        assert!(
            err.to_string().ends_with("run `kibotos migrate` first"),
            "{err:#}"
        );
        assert_eq!(err.chain().count(), 1, "one line: {err:#}");
        kibotos_db::migrate(&db).await.unwrap();
        migrated(&db).await.unwrap();
    }

    #[sqlx::test]
    async fn serve_runs_on_a_schema_ahead_of_the_binary_so_rollback_works(db: PgPool) {
        kibotos_db::migrate(&db).await.unwrap();
        sqlx::query(
            "insert into _sqlx_migrations (version, description, success, checksum, execution_time)
            values (99990101000000, 'from a newer release', true, '\\x00', 0)",
        )
        .execute(&db)
        .await
        .unwrap();
        migrated(&db).await.unwrap();
    }

    #[sqlx::test]
    async fn the_cli_commands_that_write_refuse_a_database_with_pending_migrations(db: PgPool) {
        let base = std::env::var("DATABASE_URL").unwrap();
        let database_url = format!(
            "{}/{}",
            base.rsplit_once('/').unwrap().0,
            db.connect_options().get_database().unwrap()
        );
        let runner = || {
            create_runner(CreateRunnerArgs {
                db: DbArgs {
                    database_url: database_url.clone(),
                },
                name: "r1".into(),
            })
        };
        let err = runner().await.unwrap_err();
        assert!(
            err.to_string().ends_with("run `kibotos migrate` first"),
            "{err:#}"
        );
        kibotos_db::migrate(&db).await.unwrap();
        runner().await.unwrap();
    }

    #[test]
    fn import_limits_parse_from_seconds_and_bytes() {
        let cli = Cli::try_parse_from([
            "kibotos",
            "import",
            "bitbucket",
            "--database-url",
            "postgres://localhost/kibotos",
            "--url",
            "https://bitbucket.example.com",
            "--token-file",
            "token",
            "--project",
            "PRJ",
            "--import-git-timeout",
            "90",
            "--import-max-repo-bytes",
            "1024",
        ])
        .unwrap();
        let Command::Import(ImportCommand::Bitbucket(args)) = cli.command else {
            unreachable!("import parses as import");
        };
        let limits = kibotos_import::Limits::from(args.limits);
        assert_eq!(limits.git_timeout, Duration::from_secs(90));
        assert_eq!(limits.max_repo_bytes, 1024);
        assert_eq!(args.repo, None);
        let defaults = Cli::try_parse_from([
            "kibotos",
            "serve",
            "--database-url",
            "postgres://localhost/kibotos",
        ])
        .unwrap();
        let Command::Serve(args) = defaults.command else {
            unreachable!("serve parses as serve");
        };
        assert_eq!(
            kibotos_import::Limits::from(args.limits),
            kibotos_import::Limits::default()
        );
    }

    #[test]
    fn an_empty_webhook_allow_list_means_no_exceptions() {
        assert_eq!(allow("").unwrap().len(), 0);
        assert_eq!(
            allow("10.0.0.0/8, fd00::/8,").unwrap().as_ref(),
            [
                "10.0.0.0/8".parse::<IpNet>().unwrap(),
                "fd00::/8".parse().unwrap()
            ]
        );
        assert!(allow("10.0.0.0/8,nope").is_err());
    }
}
