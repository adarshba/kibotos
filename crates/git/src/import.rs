use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use git2::{ErrorCode, Oid, Repository};
use tokio::io::AsyncReadExt;
use tokio::task;

use crate::service::git;
use crate::{Error, Sha, Store, open};

const POLL: Duration = Duration::from_secs(2);
const MAX_STDERR: usize = 4_096;
const MAX_WALK: usize = 10_000;
const REFLOG: &str = "kibotos: import";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub git_timeout: Duration,
    pub max_repo_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            git_timeout: Duration::from_mins(30),
            max_repo_bytes: 4 << 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub source: i64,
    pub number: i64,
    pub head: Sha,
}

impl Store {
    pub async fn mirror(
        &self,
        owner: &str,
        name: &str,
        url: &str,
        token: &str,
        limits: &Limits,
    ) -> Result<(), Error> {
        let path = self.path(owner, name)?;
        if !path.is_dir() {
            return Err(Error::Missing(path));
        }
        let home = tempfile::tempdir()?;
        let mut command = git();
        command.args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "http.followRedirects=false",
            "-c",
            "credential.helper=",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
        ]);
        if url.starts_with("http://") {
            command.args(["-c", "protocol.http.allow=always"]);
        }
        command
            .arg("--git-dir")
            .arg(&path)
            .args([
                "fetch",
                "--no-write-fetch-head",
                "--force",
                "--prune",
                "--no-tags",
                url,
                "+refs/heads/*:refs/heads/*",
                "+refs/tags/*:refs/tags/*",
                "+refs/pull-requests/*/from:refs/import/pull/*",
            ])
            .env("HOME", home.path())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.extraHeader")
            .env(
                "GIT_CONFIG_VALUE_0",
                format!("Authorization: Bearer {token}"),
            )
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let mut stderr = child.stderr.take();
        let errors = tokio::spawn(async move {
            let mut text = Vec::new();
            if let Some(stderr) = stderr.as_mut() {
                let mut chunk = [0; 1024];
                while let Ok(read) = stderr.read(&mut chunk).await {
                    if read == 0 {
                        break;
                    }
                    let room = MAX_STDERR.saturating_sub(text.len());
                    text.extend_from_slice(&chunk[..read.min(room)]);
                }
            }
            String::from_utf8_lossy(&text).trim().to_owned()
        });
        let objects = path.join("objects");
        let started = Instant::now();
        let mut every = tokio::time::interval(POLL);
        let status = loop {
            tokio::select! {
                status = child.wait() => break status?,
                _ = every.tick() => {
                    if started.elapsed() > limits.git_timeout {
                        child.kill().await?;
                        return Err(Error::TimedOut(limits.git_timeout));
                    }
                    let dir = objects.clone();
                    let size = task::spawn_blocking(move || size(&dir)).await??;
                    if size > limits.max_repo_bytes {
                        child.kill().await?;
                        return Err(Error::TooLarge(limits.max_repo_bytes));
                    }
                }
            }
        };
        let stderr = scrub(&errors.await?, token);
        if !status.success() {
            return Err(Error::Fetch(stderr));
        }
        if task::spawn_blocking(move || size(&objects)).await?? > limits.max_repo_bytes {
            return Err(Error::TooLarge(limits.max_repo_bytes));
        }
        Ok(())
    }

    pub async fn pin_pulls(&self, owner: &str, name: &str, pins: &[Pin]) -> Result<(), Error> {
        let path = self.path(owner, name)?;
        let pins = pins.to_vec();
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            for pin in pins {
                let fetched = repo
                    .find_reference(&format!("refs/import/pull/{}", pin.source))
                    .and_then(|reference| reference.peel_to_commit())
                    .map(|commit| commit.id());
                let forced = fetched.is_ok();
                let target = match fetched {
                    Ok(oid) => Some(oid),
                    Err(err) if err.code() == ErrorCode::NotFound => {
                        let head = pin.head.oid()?;
                        commit_exists(&repo, head)?.then_some(head)
                    }
                    Err(err) => return Err(err.into()),
                };
                let Some(oid) = target else { continue };
                let name = format!("refs/pull/{}/head", pin.number);
                if let Err(err) = repo.reference(&name, oid, forced, REFLOG)
                    && err.code() != ErrorCode::Exists
                {
                    return Err(err.into());
                }
            }
            let names: Vec<String> = repo
                .references_glob("refs/import/*")?
                .filter_map(|reference| reference.ok()?.name().ok().map(str::to_owned))
                .collect();
            for name in names {
                repo.find_reference(&name)?.delete()?;
            }
            Ok(())
        })
        .await?
    }

    pub async fn parents(
        &self,
        owner: &str,
        name: &str,
        sha: &Sha,
    ) -> Result<Option<Vec<Sha>>, Error> {
        let path = self.path(owner, name)?;
        let sha = sha.clone();
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            match repo.find_commit(sha.oid()?) {
                Ok(commit) => Ok(Some(commit.parent_ids().map(Sha::of).collect())),
                Err(err) if err.code() == ErrorCode::NotFound => Ok(None),
                Err(err) => Err(err.into()),
            }
        })
        .await?
    }

    pub async fn merge_commit(
        &self,
        owner: &str,
        name: &str,
        target: &str,
        head: &Sha,
    ) -> Result<Option<Sha>, Error> {
        let path = self.path(owner, name)?;
        let (target, head) = (target.to_owned(), head.clone());
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            let head = head.oid()?;
            let tip = match repo
                .find_reference(&format!("refs/heads/{target}"))
                .and_then(|reference| reference.peel_to_commit())
            {
                Ok(tip) => tip.id(),
                Err(err) if err.code() == ErrorCode::NotFound => return Ok(None),
                Err(err) => return Err(err.into()),
            };
            if !commit_exists(&repo, head)? {
                return Ok(None);
            }
            let mut walk = repo.revwalk()?;
            walk.push(tip)?;
            walk.simplify_first_parent()?;
            for oid in walk.take(MAX_WALK) {
                let commit = repo.find_commit(oid?)?;
                if commit.parent_ids().skip(1).any(|parent| parent == head) {
                    return Ok(Some(Sha::of(commit.id())));
                }
            }
            let contained = tip == head || repo.graph_descendant_of(tip, head)?;
            Ok(contained.then(|| Sha::of(head)))
        })
        .await?
    }

    pub async fn set_default_branch(
        &self,
        owner: &str,
        name: &str,
        branch: &str,
    ) -> Result<bool, Error> {
        let path = self.path(owner, name)?;
        let refname = format!("refs/heads/{branch}");
        task::spawn_blocking(move || {
            let repo = open(&path)?;
            match repo.find_reference(&refname) {
                Ok(_) => {
                    repo.set_head(&refname)?;
                    Ok(true)
                }
                Err(err) if err.code() == ErrorCode::NotFound => Ok(false),
                Err(err) => Err(err.into()),
            }
        })
        .await?
    }
}

// stderr is captured up to MAX_STDERR bytes, so a token can be cut short at its end.
fn scrub(text: &str, token: &str) -> String {
    if token.is_empty() {
        return text.to_owned();
    }
    let text = text.replace(token, "***");
    let partial = token
        .char_indices()
        .map(|(at, _)| &token[..at])
        .rev()
        .find(|prefix| !prefix.is_empty() && text.ends_with(prefix));
    match partial {
        Some(prefix) => format!("{}***", &text[..text.len() - prefix.len()]),
        None => text,
    }
}

fn commit_exists(repo: &Repository, oid: Oid) -> Result<bool, Error> {
    match repo.find_commit(oid) {
        Ok(_) => Ok(true),
        Err(err) if err.code() == ErrorCode::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

// git renames and deletes its temporary pack files while it fetches, so an entry can vanish
// between listing a directory and reading it.
fn size(dir: &Path) -> std::io::Result<u64> {
    let gone = |err: &std::io::Error| err.kind() == std::io::ErrorKind::NotFound;
    let entries = match std::fs::read_dir(dir) {
        Err(err) if gone(&err) => return Ok(0),
        entries => entries?,
    };
    let mut total = 0;
    for entry in entries {
        let meta = match entry.and_then(|entry| entry.metadata().map(|meta| (entry, meta))) {
            Err(err) if gone(&err) => continue,
            found => found?,
        };
        total += if meta.1.is_dir() {
            size(&meta.0.path())?
        } else {
            meta.1.len()
        };
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use git2::Oid;

    use super::*;
    use crate::testing::{Change, Sandbox};

    fn sha(oid: Oid) -> Sha {
        Sha::of(oid)
    }

    #[tokio::test]
    async fn parents_name_each_parent_and_none_for_a_missing_commit() {
        let sandbox = Sandbox::new().await;
        let root = sandbox.commit("main", &[], &[Change::Put("a", b"1")], 1, "root");
        let side = sandbox.commit("side", &[root], &[Change::Put("b", b"1")], 2, "side");
        let merge = sandbox.commit("main", &[root, side], &[], 3, "merge");
        let store = &sandbox.store;
        assert_eq!(
            store
                .parents("alice", "kibotos", &sha(merge))
                .await
                .unwrap(),
            Some(vec![sha(root), sha(side)])
        );
        assert_eq!(
            store.parents("alice", "kibotos", &sha(root)).await.unwrap(),
            Some(vec![])
        );
        let missing = Sha::parse(&"e".repeat(40)).unwrap();
        assert_eq!(
            store.parents("alice", "kibotos", &missing).await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn the_merge_commit_is_found_on_the_first_parent_history() {
        let sandbox = Sandbox::new().await;
        let root = sandbox.commit("main", &[], &[Change::Put("a", b"1")], 1, "root");
        let topic = sandbox.commit("topic", &[root], &[Change::Put("b", b"1")], 2, "topic");
        let merge = sandbox.commit("main", &[root, topic], &[], 3, "merge");
        let after = sandbox.commit("main", &[merge], &[Change::Put("c", b"1")], 4, "after");
        let fast = sandbox.commit("fast", &[after], &[Change::Put("d", b"1")], 5, "fast");
        let store = &sandbox.store;
        let found = |head: Oid| async move {
            store
                .merge_commit("alice", "kibotos", "main", &sha(head))
                .await
                .unwrap()
        };
        assert_eq!(found(topic).await, Some(sha(merge)));
        assert_eq!(found(root).await, Some(sha(root)), "held by the target");
        assert_eq!(found(fast).await, None, "not in the target");
        sandbox
            .repo
            .reference("refs/heads/main", fast, true, "ff")
            .unwrap();
        assert_eq!(found(fast).await, Some(sha(fast)));
        assert_eq!(
            store
                .merge_commit("alice", "kibotos", "gone", &sha(topic))
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn pins_point_pull_heads_at_fetched_refs_or_known_heads_and_drop_import_refs() {
        let sandbox = Sandbox::new().await;
        let root = sandbox.commit("main", &[], &[Change::Put("a", b"1")], 1, "root");
        let fetched = sandbox.commit("topic", &[root], &[Change::Put("b", b"1")], 2, "topic");
        let repo = &sandbox.repo;
        repo.reference("refs/import/pull/7", fetched, true, "test")
            .unwrap();
        repo.reference("refs/pull/6/head", fetched, true, "test")
            .unwrap();
        repo.find_reference("refs/heads/topic")
            .unwrap()
            .delete()
            .unwrap();
        let missing = Sha::parse(&"e".repeat(40)).unwrap();
        sandbox
            .store
            .pin_pulls(
                "alice",
                "kibotos",
                &[
                    Pin {
                        source: 7,
                        number: 3,
                        head: missing.clone(),
                    },
                    Pin {
                        source: 8,
                        number: 4,
                        head: sha(root),
                    },
                    Pin {
                        source: 9,
                        number: 5,
                        head: missing,
                    },
                    Pin {
                        source: 10,
                        number: 6,
                        head: sha(root),
                    },
                ],
            )
            .await
            .unwrap();
        let target = |name: &str| {
            repo.find_reference(name)
                .ok()
                .and_then(|reference| reference.target())
        };
        assert_eq!(target("refs/pull/3/head"), Some(fetched));
        assert_eq!(target("refs/pull/4/head"), Some(root));
        assert_eq!(target("refs/pull/5/head"), None);
        assert_eq!(
            target("refs/pull/6/head"),
            Some(fetched),
            "a known head never moves a pull head kibotos already holds"
        );
        assert_eq!(target("refs/import/pull/7"), None);
    }

    #[test]
    fn scrubbed_stderr_hides_whole_and_cut_short_tokens() {
        let token = "BBDC-secret";
        assert_eq!(
            scrub(
                "auth BBDC-secret failed; Authorization: Bearer BBDC-se",
                token
            ),
            "auth *** failed; Authorization: Bearer ***"
        );
        assert_eq!(scrub("fatal: no such repo", token), "fatal: no such repo");
        assert_eq!(scrub("fatal: B", ""), "fatal: B");
    }

    #[tokio::test]
    async fn the_default_branch_moves_only_to_an_existing_branch() {
        let sandbox = Sandbox::new().await;
        let root = sandbox.commit("main", &[], &[Change::Put("a", b"1")], 1, "root");
        sandbox.commit("develop", &[root], &[], 2, "dev");
        let store = &sandbox.store;
        assert!(
            store
                .set_default_branch("alice", "kibotos", "develop")
                .await
                .unwrap()
        );
        assert!(
            !store
                .set_default_branch("alice", "kibotos", "nope")
                .await
                .unwrap()
        );
        assert_eq!(
            sandbox.repo.head().unwrap().name().ok(),
            Some("refs/heads/develop")
        );
    }

    #[tokio::test]
    async fn mirror_refuses_a_missing_repository() {
        let sandbox = Sandbox::new().await;
        let err = sandbox
            .store
            .mirror(
                "alice",
                "nope",
                "https://example.invalid/x.git",
                "t",
                &Limits::default(),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Missing(_)), "{err:?}");
    }
}
