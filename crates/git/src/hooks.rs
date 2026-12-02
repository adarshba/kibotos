use std::fs::Permissions;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Stdio;

use git2::{Oid, Repository};
use kibotos_core::webhook::{CommitPerson, CommitRef, MAX_TEXT};
use tempfile::NamedTempFile;
use tokio::process::Command;
use tokio::task;

use crate::{Error, Store};

const HOOKS: [(&str, &str); 2] = [
    (
        "pre-receive",
        "#!/bin/sh\n: \"${KIBOTOS_BIN:?push through kibotos}\"\nexec \"$KIBOTOS_BIN\" hook pre-receive\n",
    ),
    (
        "post-receive",
        "#!/bin/sh\n: \"${KIBOTOS_BIN:?push through kibotos}\"\nexec \"$KIBOTOS_BIN\" hook post-receive\n",
    ),
];

const MODE: u32 = 0o755;

const FIRST_CHOICES: [&str; 2] = ["main", "master"];

impl Store {
    pub async fn ensure_hooks(&self, owner: &str, name: &str) -> Result<(), Error> {
        let path = self.path(owner, name)?;
        task::spawn_blocking(move || {
            if !path.is_dir() {
                return Err(Error::Missing(path));
            }
            write(&path)
        })
        .await?
    }
}

pub(crate) fn write(git_dir: &Path) -> Result<(), Error> {
    let dir = git_dir.join("hooks");
    std::fs::create_dir_all(&dir)?;
    for (name, script) in HOOKS {
        let path = dir.join(name);
        match std::fs::read(&path) {
            Ok(current)
                if current == script.as_bytes()
                    && std::fs::metadata(&path)?.mode() & 0o777 == MODE =>
            {
                continue;
            }
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err.into()),
            _ => {}
        }
        let mut file = NamedTempFile::new_in(&dir)?;
        file.write_all(script.as_bytes())?;
        file.as_file()
            .set_permissions(Permissions::from_mode(MODE))?;
        file.persist(&path).map_err(|err| err.error)?;
    }
    Ok(())
}

pub fn head_commit(git_dir: &Path, sha: &str) -> Result<Option<CommitRef>, Error> {
    let repo = Repository::open_bare(git_dir)?;
    let Ok(oid) = Oid::from_str(sha) else {
        return Ok(None);
    };
    let Ok(commit) = repo
        .find_object(oid, None)
        .and_then(|object| object.peel_to_commit())
    else {
        return Ok(None);
    };
    let author = commit.author();
    let limit = usize::try_from(MAX_TEXT).unwrap_or(usize::MAX);
    Ok(Some(CommitRef {
        id: commit.id().to_string(),
        message: crate::lossy(commit.message_bytes().into())
            .chars()
            .take(limit)
            .collect(),
        author: CommitPerson {
            name: crate::lossy(Some(author.name_bytes())),
            email: crate::lossy(Some(author.email_bytes())),
        },
        timestamp: crate::history::when(author.when()),
    }))
}

pub fn adopt_head(git_dir: &Path, pushed: &[&str]) -> Result<String, Error> {
    let repo = Repository::open_bare(git_dir)?;
    let head = repo.find_reference("HEAD")?;
    let target = head.symbolic_target().ok().flatten().map(str::to_owned);
    if let Some(target) = &target
        && let Some(branch) = target.strip_prefix("refs/heads/")
        && repo.find_reference(target).is_ok()
    {
        return Ok(branch.to_owned());
    }
    let branches: Vec<&str> = pushed
        .iter()
        .filter_map(|name| name.strip_prefix("refs/heads/"))
        .filter(|branch| repo.find_reference(&format!("refs/heads/{branch}")).is_ok())
        .collect();
    let choice = FIRST_CHOICES
        .into_iter()
        .find(|choice| branches.contains(choice))
        .or_else(|| branches.first().copied());
    match (
        choice,
        target
            .as_deref()
            .and_then(|t| t.strip_prefix("refs/heads/")),
    ) {
        (Some(branch), _) => {
            repo.set_head(&format!("refs/heads/{branch}"))?;
            Ok(branch.to_owned())
        }
        (None, Some(unborn)) => Ok(unborn.to_owned()),
        (None, None) => Ok(FIRST_CHOICES[0].to_owned()),
    }
}

// No env_clear(): inside pre-receive, receive-pack points GIT_OBJECT_DIRECTORY at the quarantine
// that holds the pushed objects. See git-receive-pack(1), "QUARANTINE ENVIRONMENT".
pub async fn is_ancestor(git_dir: &Path, old: &str, new: &str) -> Result<bool, Error> {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("--git-dir")
            .arg(git_dir)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
    };
    for oid in [old, new] {
        let peeled = git(&["cat-file", "-t", &format!("{oid}^{{}}")]).await?;
        if !peeled.status.success() {
            return Err(Error::MergeBase(
                String::from_utf8_lossy(&peeled.stderr).trim().to_owned(),
            ));
        }
        if peeled.stdout.trim_ascii() != b"commit" {
            return Ok(false);
        }
    }
    let output = git(&["merge-base", "--is-ancestor", old, new]).await?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(Error::MergeBase(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Sandbox;

    async fn repo() -> (tempfile::TempDir, Store, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        (dir, store, path)
    }

    fn branch(path: &Path, name: &str) {
        let repo = Repository::open_bare(path).unwrap();
        let tree = repo
            .find_tree(repo.treebuilder(None).unwrap().write().unwrap())
            .unwrap();
        let who = git2::Signature::now("A", "a@example.com").unwrap();
        repo.commit(
            Some(&format!("refs/heads/{name}")),
            &who,
            &who,
            "x",
            &tree,
            &[],
        )
        .unwrap();
    }

    fn head(path: &Path) -> String {
        Repository::open_bare(path)
            .unwrap()
            .find_reference("HEAD")
            .unwrap()
            .symbolic_target()
            .unwrap()
            .unwrap()
            .to_owned()
    }

    #[tokio::test]
    async fn hooks_are_executable_and_fail_closed_without_kibotos() {
        let (_dir, _store, path) = repo().await;
        for (name, _) in HOOKS {
            let hook = path.join("hooks").join(name);
            assert_eq!(std::fs::metadata(&hook).unwrap().mode() & 0o777, MODE);
            let run = std::process::Command::new(&hook)
                .env_clear()
                .output()
                .unwrap();
            assert!(!run.status.success(), "{name}");
            let stderr = String::from_utf8_lossy(&run.stderr);
            assert!(stderr.contains("push through kibotos"), "{stderr}");
        }
    }

    #[tokio::test]
    async fn ensure_hooks_restores_missing_or_edited_hooks_and_leaves_good_ones() {
        let (_dir, store, path) = repo().await;
        let pre = path.join("hooks/pre-receive");
        let post = path.join("hooks/post-receive");
        std::fs::remove_file(&pre).unwrap();
        std::fs::write(&post, "#!/bin/sh\nexit 0\n").unwrap();
        store.ensure_hooks("alice", "kibotos").await.unwrap();
        assert_eq!(std::fs::read_to_string(&pre).unwrap(), HOOKS[0].1);
        assert_eq!(std::fs::read_to_string(&post).unwrap(), HOOKS[1].1);

        let inode = std::fs::metadata(&pre).unwrap().ino();
        store.ensure_hooks("alice", "kibotos").await.unwrap();
        assert_eq!(
            std::fs::metadata(&pre).unwrap().ino(),
            inode,
            "unchanged hook kept"
        );
        let mut names: Vec<_> = std::fs::read_dir(path.join("hooks"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["README.sample", "post-receive", "pre-receive"],
            "no temp files left behind"
        );
    }

    #[tokio::test]
    async fn ensure_hooks_makes_hooks_that_lost_their_mode_executable_again() {
        let (_dir, store, path) = repo().await;
        for (name, _) in HOOKS {
            let hook = path.join("hooks").join(name);
            std::fs::set_permissions(&hook, Permissions::from_mode(0o644)).unwrap();
        }
        store.ensure_hooks("alice", "kibotos").await.unwrap();
        for (name, script) in HOOKS {
            let hook = path.join("hooks").join(name);
            assert_eq!(
                std::fs::metadata(&hook).unwrap().mode() & 0o777,
                MODE,
                "{name}"
            );
            assert_eq!(std::fs::read_to_string(&hook).unwrap(), script);
        }
    }

    #[tokio::test]
    async fn ensure_hooks_refuses_a_missing_repo_without_creating_it() {
        let (dir, store, _path) = repo().await;
        let err = store.ensure_hooks("alice", "gone").await.unwrap_err();
        assert!(matches!(err, Error::Missing(_)), "{err:?}");
        assert!(!dir.path().join("repos/alice/gone.git").exists());
    }

    #[tokio::test]
    async fn adopt_head_keeps_a_born_head() {
        let (_dir, _store, path) = repo().await;
        branch(&path, "main");
        branch(&path, "trunk");
        assert_eq!(adopt_head(&path, &["refs/heads/trunk"]).unwrap(), "main");
        assert_eq!(head(&path), "refs/heads/main");
    }

    #[tokio::test]
    async fn adopt_head_prefers_main_then_master_then_the_first_branch() {
        let (_dir, _store, path) = repo().await;
        branch(&path, "trunk");
        branch(&path, "master");
        let pushed = ["refs/tags/v1", "refs/heads/trunk", "refs/heads/master"];
        assert_eq!(adopt_head(&path, &pushed).unwrap(), "master");
        assert_eq!(head(&path), "refs/heads/master");

        let (_dir, _store, path) = repo().await;
        branch(&path, "trunk");
        branch(&path, "feature/x");
        let pushed = ["refs/heads/feature/x", "refs/heads/trunk"];
        assert_eq!(adopt_head(&path, &pushed).unwrap(), "feature/x");
        assert_eq!(
            adopt_head(&path, &pushed).unwrap(),
            "feature/x",
            "converges"
        );
    }

    #[tokio::test]
    async fn is_ancestor_tells_fast_forwards_from_rewrites() {
        let sandbox = Sandbox::new().await;
        let base = sandbox.commit("main", &[], &[], 1, "base");
        let next = sandbox.commit("main", &[base], &[], 2, "next");
        let other = sandbox.commit("other", &[base], &[], 3, "other");
        let path = sandbox.repo.path().to_owned();
        let check = |old: git2::Oid, new: git2::Oid| {
            let path = path.clone();
            async move {
                is_ancestor(&path, &old.to_string(), &new.to_string())
                    .await
                    .unwrap()
            }
        };
        assert!(check(base, next).await);
        assert!(check(next, next).await);
        assert!(!check(next, base).await);
        assert!(!check(next, other).await);
        let repo = Repository::open(&path).unwrap();
        let tree = repo.find_commit(next).unwrap().tree_id();
        let tag = repo
            .tag_annotation_create(
                "t",
                &repo.find_object(tree, None).unwrap(),
                &git2::Signature::now("A", "a@example.com").unwrap(),
                "t",
            )
            .unwrap();
        let blob = repo.blob(b"blob\n").unwrap();
        for (old, new) in [(tree, next), (next, tree), (tag, next), (next, blob)] {
            assert!(
                !check(old, new).await,
                "{old} -> {new} is not a fast-forward"
            );
        }
        let missing = is_ancestor(&path, &"1".repeat(40), &next.to_string()).await;
        assert!(matches!(missing, Err(Error::MergeBase(_))), "{missing:?}");
    }

    #[tokio::test]
    async fn adopt_head_leaves_an_unborn_head_when_no_branch_arrived() {
        let (_dir, _store, path) = repo().await;
        assert_eq!(adopt_head(&path, &["refs/tags/v1"]).unwrap(), "main");
        assert_eq!(
            adopt_head(&path, &["refs/heads/deleted"]).unwrap(),
            "main",
            "a pushed name that is not a branch now is ignored"
        );
        assert_eq!(head(&path), "refs/heads/main");
    }
}
