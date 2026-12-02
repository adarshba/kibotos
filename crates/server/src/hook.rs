use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, ValueEnum};
use kibotos_git::Store;
use sqlx::PgPool;
use tokio::sync::Semaphore;

use crate::pull;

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
        HookName::PreReceive => pre_receive(&updates),
        HookName::PostReceive => {
            post_receive(&args, &updates, Path::new(".")).await;
            ExitCode::SUCCESS
        }
    }
}

fn pre_receive(updates: &[RefUpdate]) -> ExitCode {
    let mut refused = false;
    for update in updates {
        if let Err(reason) = check(update) {
            eprintln!("kibotos: {} refused: {reason}", update.name);
            refused = true;
        }
    }
    if refused {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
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
        eprintln!(
            "kibotos: warning: your refs are updated, but the push was not recorded; the next push will record it"
        );
        return;
    };
    if kibotos_db::repos::record_push(&db, args.repo_id, &head)
        .await
        .is_err()
    {
        eprintln!(
            "kibotos: warning: your refs are updated, but the push was not recorded; the next push will record it"
        );
    }
    update_pulls(args, &db, updates).await;
    db.close().await;
}

async fn update_pulls(args: &HookArgs, db: &PgPool, updates: &[RefUpdate]) {
    let (Some(actor), Some(data_dir)) = (args.user_id, &args.data_dir) else {
        return;
    };
    let repo = match kibotos_db::repos::by_id(db, args.repo_id).await {
        Ok(Some(repo)) => repo,
        Ok(None) => return,
        Err(err) => {
            eprintln!("kibotos: warning: pull requests were not updated: {err}");
            return;
        }
    };
    let store = match Store::open(data_dir).await {
        Ok(store) => store,
        Err(err) => {
            eprintln!("kibotos: warning: pull requests were not updated: {err}");
            return;
        }
    };
    pull::on_push(db, &store, &Semaphore::new(1), &repo, actor, updates).await;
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

    #[test]
    fn pre_receive_refuses_the_whole_push_when_one_ref_is_refused() {
        let input = format!(
            "{ZERO_OID} {a} refs/heads/main\n{ZERO_OID} {a} refs/pull/1/head\n",
            a = "a".repeat(40)
        );
        let updates = read_updates(input.as_bytes()).unwrap();
        assert_eq!(pre_receive(&updates), ExitCode::FAILURE);
        assert_eq!(pre_receive(&updates[..1]), ExitCode::SUCCESS);
        assert!(read_updates("garbage\n".as_bytes()).is_err());
    }
}
