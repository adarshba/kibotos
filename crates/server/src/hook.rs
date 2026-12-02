use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, ValueEnum};
use kibotos_core::{Change, Restriction, Rule, applicable, refuse};
use kibotos_db::branch_permissions;
use kibotos_db::repos::Repo;
use kibotos_git::Store;
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::Semaphore;

use crate::{ci, pull, webhook};

const RULES_TIMEOUT: Duration = Duration::from_secs(5);
const NOT_RECORDED: &str =
    "warning: your refs are updated, but the push was not recorded; the next push will record it";

#[derive(Debug, Clone, Default)]
pub struct HookEnv {
    pub bin: PathBuf,
    pub database_url: String,
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefUpdate {
    pub old: Option<String>,
    pub new: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, Copy)]
pub struct Push<'a> {
    pub repo_id: i64,
    pub head: &'a str,
    pub user: Option<i64>,
    pub deploy_key: Option<i64>,
    pub updates: &'a [RefUpdate],
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum HookName {
    PreReceive,
    PostReceive,
}

#[derive(Args)]
pub struct HookArgs {
    #[arg(value_enum)]
    name: HookName,
    #[arg(long, env = "KIBOTOS_DATABASE_URL", hide_env_values = true)]
    database_url: String,
    #[arg(long, env = "KIBOTOS_REPO_ID")]
    repo_id: i64,
    #[arg(long, env = "KIBOTOS_USER_ID")]
    user_id: Option<i64>,
    #[arg(long, env = "KIBOTOS_DEPLOY_KEY_ID", conflicts_with = "user_id")]
    deploy_key_id: Option<i64>,
    #[arg(long, env = "KIBOTOS_DATA_DIR")]
    data_dir: Option<PathBuf>,
}

impl RefUpdate {
    fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split(' ');
        let (old, new, name) = (fields.next()?, fields.next()?, fields.next()?);
        if fields.next().is_some() || name.is_empty() {
            return None;
        }
        let oid = |text: &str| {
            let hex = matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit());
            hex.then(|| text.bytes().any(|b| b != b'0').then(|| text.to_owned()))
        };
        Some(Self {
            old: oid(old)?,
            new: oid(new)?,
            name: name.to_owned(),
        })
    }
}

fn check(update: &RefUpdate) -> Result<(), String> {
    if update.name.starts_with("refs/heads/") || update.name.starts_with("refs/tags/") {
        Ok(())
    } else {
        Err("only branches (refs/heads/) and tags (refs/tags/) can be pushed".to_owned())
    }
}

fn read_updates(input: impl BufRead) -> Result<Vec<RefUpdate>, String> {
    input
        .lines()
        .map(|line| {
            let line = line.map_err(|err| format!("reading ref updates: {err}"))?;
            RefUpdate::parse(&line).ok_or_else(|| format!("malformed ref update line: {line:?}"))
        })
        .collect()
}

pub async fn run(args: HookArgs) -> ExitCode {
    let updates = match read_updates(std::io::stdin().lock()) {
        Ok(updates) => updates,
        Err(err) => {
            eprintln!("kibotos: {err}");
            return ExitCode::FAILURE;
        }
    };
    match args.name {
        HookName::PreReceive => pre_receive(&args, &updates, Path::new(".")).await,
        HookName::PostReceive => {
            post_receive(&args, &updates, Path::new(".")).await;
            ExitCode::SUCCESS
        }
    }
}

async fn pre_receive(args: &HookArgs, updates: &[RefUpdate], git_dir: &Path) -> ExitCode {
    let mut refused: Vec<String> = updates
        .iter()
        .filter_map(|update| {
            check(update)
                .err()
                .map(|reason| format!("{} refused: {reason}", update.name))
        })
        .collect();
    if refused.is_empty() {
        refused = match permitted(args, updates, git_dir).await {
            Ok(refused) => refused,
            Err(err) => {
                eprintln!(
                    "kibotos: could not check branch permissions ({err}); nothing was pushed, try again"
                );
                return ExitCode::FAILURE;
            }
        };
    }
    for line in &refused {
        eprintln!("kibotos: {line}");
    }
    if refused.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn load_rules(args: &HookArgs) -> Result<Vec<Rule>, String> {
    let mut conn = PgConnection::connect(&args.database_url)
        .await
        .map_err(|err| err.to_string())?;
    let rules = branch_permissions::rules(&mut conn, args.repo_id, args.user_id)
        .await
        .map_err(|err| err.to_string())?;
    let _ = conn.close().await;
    Ok(rules)
}

async fn permitted(
    args: &HookArgs,
    updates: &[RefUpdate],
    git_dir: &Path,
) -> Result<Vec<String>, String> {
    let rules = tokio::time::timeout(RULES_TIMEOUT, load_rules(args))
        .await
        .map_err(|_| "the database did not answer within 5 s".to_owned())??;
    let mut refused = Vec::new();
    for update in updates {
        let kinds = applicable(&rules, &update.name);
        let change = match (&update.old, &update.new) {
            (Some(old), Some(new)) => {
                let forced = refuse(&kinds, Change::Update { forced: false }).is_none()
                    && kinds.contains(&Restriction::FastForwardOnly)
                    && !kibotos_git::is_ancestor(git_dir, old, new)
                        .await
                        .map_err(|err| err.to_string())?;
                Change::Update { forced }
            }
            (Some(_), None) => Change::Delete,
            (None, _) => Change::Create,
        };
        if let Some(kind) = refuse(&kinds, change) {
            refused.push(refusal(&rules, &update.name, kind));
        }
    }
    Ok(refused)
}

pub fn refusal(rules: &[Rule], refname: &str, kind: Restriction) -> String {
    let short = refname
        .strip_prefix("refs/heads/")
        .or_else(|| refname.strip_prefix("refs/tags/"))
        .unwrap_or(refname);
    let rule = rules
        .iter()
        .find(|rule| rule.kind == kind && !rule.exempt && rule.matcher.matches(refname))
        .map_or_else(String::new, |rule| rule.matcher.to_string());
    let (what, advice) = match kind {
        Restriction::ReadOnly => ("is read-only", "ask a repo admin for an exemption"),
        Restriction::NoDeletes => ("can't be deleted", "ask a repo admin for an exemption"),
        Restriction::FastForwardOnly => ("can't be rewritten", "pull, then push without --force"),
        Restriction::PullRequestOnly => (
            "takes changes only through pull requests",
            "push another branch and open one",
        ),
    };
    format!("{refname} refused: {short} {what} (branch permission \"{rule}\"); {advice}")
}

async fn post_receive(args: &HookArgs, updates: &[RefUpdate], git_dir: &Path) {
    let pushed: Vec<String> = updates
        .iter()
        .filter(|update| update.new.is_some())
        .map(|update| update.name.clone())
        .collect();
    let dir = git_dir.to_owned();
    let head = tokio::task::spawn_blocking(move || {
        let pushed: Vec<&str> = pushed.iter().map(String::as_str).collect();
        kibotos_git::adopt_head(&dir, &pushed)
    })
    .await
    .map_err(kibotos_git::Error::from)
    .flatten();
    let head = match head {
        Ok(head) => head,
        Err(err) => {
            eprintln!("kibotos: warning: could not set the default branch: {err}");
            return;
        }
    };
    let Ok(db) = kibotos_db::connect(&args.database_url).await else {
        eprintln!("kibotos: {NOT_RECORDED}");
        return;
    };
    let store = match &args.data_dir {
        Some(data_dir) => match Store::open(data_dir).await {
            Ok(store) => Some(store),
            Err(err) => {
                eprintln!("kibotos: warning: pull requests and pipelines were not updated: {err}");
                None
            }
        },
        None => None,
    };
    let push = Push {
        repo_id: args.repo_id,
        head: &head,
        user: args.user_id,
        deploy_key: args.deploy_key_id,
        updates,
    };
    for line in received(&db, store.as_ref(), git_dir, &push).await {
        eprintln!("kibotos: {line}");
    }
    db.close().await;
}

pub async fn moved(
    db: &PgPool,
    store: &Store,
    repo: &Repo,
    user: i64,
    updates: &[RefUpdate],
) -> Vec<String> {
    if updates.is_empty() {
        return Vec::new();
    }
    let push = Push {
        repo_id: repo.id,
        head: &repo.default_branch,
        user: Some(user),
        deploy_key: None,
        updates,
    };
    let lines = match store.path(&repo.owner, &repo.name) {
        Ok(git_dir) => received(db, Some(store), &git_dir, &push).await,
        Err(err) => vec![format!(
            "warning: pull requests, pipelines and webhooks were not updated: {err}"
        )],
    };
    lines
        .into_iter()
        .filter(|line| line.starts_with("warning:"))
        .collect()
}

pub async fn received(
    db: &PgPool,
    store: Option<&Store>,
    git_dir: &Path,
    push: &Push<'_>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if kibotos_db::repos::record_push(db, push.repo_id, push.head)
        .await
        .is_err()
    {
        lines.push(NOT_RECORDED.to_owned());
    }
    if let Some(store) = store {
        lines.extend(after_push(db, store, push).await);
    }
    let queued = match webhook::sender(db, push.user, push.deploy_key).await {
        Ok(sender) => webhook::push(db, git_dir, push.repo_id, sender, push.updates).await,
        Err(err) => Err(err),
    };
    if let Err(err) = queued {
        lines.push(format!(
            "warning: webhooks for this push were not queued: {err}"
        ));
    }
    lines
}

async fn after_push(db: &PgPool, store: &Store, push: &Push<'_>) -> Vec<String> {
    let repo = match kibotos_db::repos::by_id(db, push.repo_id).await {
        Ok(Some(repo)) => repo,
        Ok(None) => return Vec::new(),
        Err(err) => {
            return vec![format!(
                "warning: pull requests and pipelines were not updated: {err}"
            )];
        }
    };
    let slots = Semaphore::new(1);
    let mut lines = pull::on_push(db, store, &slots, &repo, push.user, push.updates).await;
    lines.extend(ci::on_push(db, store, &repo, push.user, push.updates).await);
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const ZERO_OID: &str = "0000000000000000000000000000000000000000";

    fn update(name: &str) -> RefUpdate {
        RefUpdate {
            old: None,
            new: Some("a".repeat(40)),
            name: name.to_owned(),
        }
    }

    #[test]
    fn ref_updates_parse_with_the_zero_oid_as_none() {
        let a = "a".repeat(40);
        let created = RefUpdate::parse(&format!("{ZERO_OID} {a} refs/heads/main")).unwrap();
        assert_eq!(
            created,
            RefUpdate {
                old: None,
                new: Some(a.clone()),
                name: "refs/heads/main".into()
            }
        );
        let deleted = RefUpdate::parse(&format!("{a} {ZERO_OID} refs/tags/v1")).unwrap();
        assert_eq!((deleted.old, deleted.new), (Some(a.clone()), None));
        let sha256 = "b".repeat(64);
        assert!(RefUpdate::parse(&format!("{a} {sha256} refs/heads/x")).is_some());
        for bad in [
            String::new(),
            format!("{a} {a}"),
            format!("{a} {a} "),
            format!("{a} {a} refs/heads/x extra"),
            format!("xyz {a} refs/heads/x"),
            format!("{a} {} refs/heads/x", "a".repeat(39)),
        ] {
            assert_eq!(RefUpdate::parse(&bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_branches_and_tags_pass_the_check() {
        for ok in ["refs/heads/main", "refs/heads/feature/x", "refs/tags/v1"] {
            assert!(check(&update(ok)).is_ok(), "{ok}");
        }
        for bad in [
            "refs/pull/1/head",
            "refs/notes/commits",
            "refs/heads",
            "HEAD",
            "refs/meta/config",
        ] {
            assert!(check(&update(bad)).is_err(), "{bad}");
        }
    }

    fn args(database_url: &str) -> HookArgs {
        HookArgs {
            name: HookName::PreReceive,
            database_url: database_url.to_owned(),
            repo_id: 1,
            user_id: Some(1),
            deploy_key_id: None,
            data_dir: None,
        }
    }

    #[tokio::test]
    async fn pre_receive_refuses_the_whole_push_when_one_ref_is_refused() {
        let input = format!(
            "{ZERO_OID} {a} refs/heads/main\n{ZERO_OID} {a} refs/pull/1/head\n",
            a = "a".repeat(40)
        );
        let updates = read_updates(input.as_bytes()).unwrap();
        let unreachable = args("postgres://kibotos@127.0.0.1:1/kibotos");
        assert_eq!(
            pre_receive(&unreachable, &updates, Path::new(".")).await,
            ExitCode::FAILURE
        );
        assert!(read_updates("garbage\n".as_bytes()).is_err());
    }

    #[tokio::test]
    async fn pre_receive_fails_closed_without_the_database() {
        let updates = [update("refs/heads/main")];
        for url in ["postgres://kibotos@127.0.0.1:1/kibotos", "not a url"] {
            assert_eq!(
                pre_receive(&args(url), &updates, Path::new(".")).await,
                ExitCode::FAILURE,
                "{url}"
            );
        }
    }

    #[test]
    fn refusals_name_the_ref_the_reason_and_the_first_rule_by_position() {
        let rule = |value: &str, kind, exempt| Rule {
            matcher: kibotos_core::Matcher::Pattern(value.to_owned()),
            kind,
            exempt,
        };
        let rules = [
            rule("ma*", Restriction::ReadOnly, true),
            rule("m*", Restriction::ReadOnly, false),
            rule("main", Restriction::ReadOnly, false),
            rule("main", Restriction::NoDeletes, false),
            rule("v*", Restriction::FastForwardOnly, false),
            rule("*", Restriction::PullRequestOnly, false),
        ];
        let cases = [
            (
                "refs/heads/main",
                Restriction::ReadOnly,
                "refs/heads/main refused: main is read-only (branch permission \"m*\"); ask a repo admin for an exemption",
            ),
            (
                "refs/heads/main",
                Restriction::NoDeletes,
                "refs/heads/main refused: main can't be deleted (branch permission \"main\"); ask a repo admin for an exemption",
            ),
            (
                "refs/tags/v1",
                Restriction::FastForwardOnly,
                "refs/tags/v1 refused: v1 can't be rewritten (branch permission \"v*\"); pull, then push without --force",
            ),
            (
                "refs/heads/a/b",
                Restriction::PullRequestOnly,
                "refs/heads/a/b refused: a/b takes changes only through pull requests (branch permission \"*\"); push another branch and open one",
            ),
        ];
        for (refname, kind, want) in cases {
            assert_eq!(refusal(&rules, refname, kind), want);
        }
    }
}
