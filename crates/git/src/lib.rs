mod browse;
mod hooks;
mod service;

use std::io;
use std::path::{Path, PathBuf};

use git2::{ErrorCode, Repository, RepositoryInitOptions};
use kibotos_core::{NameError, validate_owner, validate_repo};
use rustix::fs::{Access, access};
use thiserror::Error;
use tokio::task::{self, JoinError};

pub use self::browse::{Body, Content, Entry, EntryKind, Node, Raw, Ref, Refs, Rev, TreePath};
pub use self::hooks::adopt_head;
pub use self::service::{Mode, Service, version};

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Git(#[from] git2::Error),
    #[error("{} already holds a repository with refs", .0.display())]
    Occupied(PathBuf),
    #[error("{} does not exist", .0.display())]
    Missing(PathBuf),
    #[error("no branch, tag or commit named {0}")]
    UnknownRev(String),
    #[error("nothing at {0}")]
    NoPath(String),
    #[error("git --version failed: {0}")]
    NoGit(String),
    #[error("git task failed: {0}")]
    Join(#[from] JoinError),
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub async fn open(data_dir: &Path) -> Result<Self, Error> {
        let root = std::path::absolute(data_dir.join("repos"))?;
        tokio::fs::create_dir_all(&root).await?;
        let store = Self { root };
        store.check().await?;
        Ok(store)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub async fn check(&self) -> Result<(), Error> {
        let root = self.root.clone();
        task::spawn_blocking(move || {
            if !std::fs::metadata(&root)?.is_dir() {
                return Err(io::Error::from(io::ErrorKind::NotADirectory));
            }
            access(&root, Access::READ_OK | Access::WRITE_OK | Access::EXEC_OK)?;
            Ok(())
        })
        .await??;
        Ok(())
    }

    pub fn path(&self, owner: &str, name: &str) -> Result<PathBuf, Error> {
        validate_owner(owner)?;
        validate_repo(name)?;
        Ok(self.root.join(owner).join(format!("{name}.git")))
    }

    pub async fn init_bare(&self, owner: &str, name: &str, id: i64) -> Result<PathBuf, Error> {
        let path = self.path(owner, name)?;
        let temp = self.root.join(owner).join(format!(".tmp-{id}.git"));
        let target = path.clone();
        task::spawn_blocking(move || {
            if target.try_exists()? {
                reuse(&target)?;
                return hooks::write(&target);
            }
            remove_dir(&temp)?;
            Repository::init_opts(
                &temp,
                RepositoryInitOptions::new()
                    .bare(true)
                    .no_reinit(true)
                    .mkpath(true)
                    .external_template(false)
                    .initial_head("main"),
            )?;
            hooks::write(&temp)?;
            std::fs::rename(&temp, &target)?;
            Ok(())
        })
        .await??;
        Ok(path)
    }

    pub async fn remove(&self, owner: &str, name: &str, id: i64) -> Result<(), Error> {
        let path = self.path(owner, name)?;
        let trash = self.root.join(owner).join(format!(".trash-{id}.git"));
        task::spawn_blocking(move || {
            remove_dir(&trash)?;
            if let Err(err) = std::fs::rename(&path, &trash)
                && err.kind() != io::ErrorKind::NotFound
            {
                return Err(err);
            }
            remove_dir(&trash)
        })
        .await??;
        Ok(())
    }

    pub async fn is_empty(&self, owner: &str, name: &str) -> Result<bool, Error> {
        let path = self.path(owner, name)?;
        task::spawn_blocking(move || Ok(has_no_refs(&open(&path)?)?)).await?
    }
}

fn open(path: &Path) -> Result<Repository, Error> {
    match Repository::open_bare(path) {
        Err(err) if err.code() == ErrorCode::NotFound => Err(Error::Missing(path.to_owned())),
        opened => Ok(opened?),
    }
}

fn reuse(path: &Path) -> Result<(), Error> {
    if has_no_refs(&Repository::open_bare(path)?)? {
        Ok(())
    } else {
        Err(Error::Occupied(path.to_owned()))
    }
}

fn has_no_refs(repo: &Repository) -> Result<bool, git2::Error> {
    Ok(repo.references()?.next().is_none())
}

fn remove_dir(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[tokio::test]
    async fn open_creates_repos_dir() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        assert_eq!(store.root(), dir.path().join("repos"));
        assert!(store.root().is_dir());
    }

    #[tokio::test]
    async fn open_refuses_read_only_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repos");
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, Permissions::from_mode(0o500)).unwrap();
        let opened = Store::open(dir.path()).await;
        std::fs::set_permissions(&root, Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(opened, Err(Error::Io(_))), "{opened:?}");
    }

    #[tokio::test]
    async fn check_fails_once_root_is_unusable() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.check().await.unwrap();

        std::fs::set_permissions(store.root(), Permissions::from_mode(0o500)).unwrap();
        assert!(
            matches!(store.check().await, Err(Error::Io(_))),
            "read-only"
        );

        std::fs::set_permissions(store.root(), Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir(store.root()).unwrap();
        assert!(matches!(store.check().await, Err(Error::Io(_))), "missing");

        std::fs::write(store.root(), "").unwrap();
        assert!(
            matches!(store.check().await, Err(Error::Io(_))),
            "not a directory"
        );
    }

    #[tokio::test]
    async fn path_follows_layout() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        assert_eq!(
            store.path("alice", "kibotos").unwrap(),
            dir.path().join("repos/alice/kibotos.git")
        );
    }

    #[tokio::test]
    async fn path_rejects_invalid_names() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        for (owner, name) in [
            ("..", "x"),
            ("alice", "../x"),
            ("api", "x"),
            ("alice", "x.git"),
            ("Alice", "x"),
        ] {
            assert!(
                matches!(store.path(owner, name), Err(Error::Name(_))),
                "{owner}/{name}"
            );
        }
    }

    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        (dir, store)
    }

    fn commit_to_main(path: &Path) {
        let repo = Repository::open_bare(path).unwrap();
        let tree = repo.treebuilder(None).unwrap().write().unwrap();
        let tree = repo.find_tree(tree).unwrap();
        let who = git2::Signature::now("Alice", "alice@example.com").unwrap();
        repo.commit(Some("refs/heads/main"), &who, &who, "first", &tree, &[])
            .unwrap();
    }

    #[tokio::test]
    async fn init_bare_creates_empty_bare_repo_on_main() {
        let (dir, store) = store().await;
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();

        assert_eq!(path, dir.path().join("repos/alice/kibotos.git"));
        let repo = Repository::open_bare(&path).unwrap();
        assert!(repo.is_bare());
        assert!(repo.references().unwrap().next().is_none());
        assert_eq!(
            repo.find_reference("HEAD")
                .unwrap()
                .symbolic_target()
                .unwrap(),
            Some("refs/heads/main")
        );
        assert!(!path.join("hooks").join("pre-commit.sample").exists());
        for hook in ["pre-receive", "post-receive"] {
            let script = std::fs::read_to_string(path.join("hooks").join(hook)).unwrap();
            assert!(script.contains(&format!("hook {hook}")), "{script}");
        }
        assert!(store.is_empty("alice", "kibotos").await.unwrap());
        assert_eq!(
            std::fs::read_dir(dir.path().join("repos/alice"))
                .unwrap()
                .count(),
            1,
            "no temp dir left behind"
        );
    }

    #[tokio::test]
    async fn is_empty_turns_false_once_a_branch_exists() {
        let (_dir, store) = store().await;
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        commit_to_main(&path);
        assert!(!store.is_empty("alice", "kibotos").await.unwrap());
    }

    #[tokio::test]
    async fn is_empty_fails_for_missing_repo() {
        let (_dir, store) = store().await;
        assert!(matches!(
            store.is_empty("alice", "gone").await,
            Err(Error::Missing(_))
        ));
    }

    #[tokio::test]
    async fn init_bare_reuses_an_empty_orphan() {
        let (_dir, store) = store().await;
        let first = store.init_bare("alice", "kibotos", 1).await.unwrap();
        let again = store.init_bare("alice", "kibotos", 2).await.unwrap();
        assert_eq!(first, again);
        assert!(store.is_empty("alice", "kibotos").await.unwrap());
    }

    #[tokio::test]
    async fn init_bare_refuses_an_orphan_with_refs_and_keeps_it() {
        let (_dir, store) = store().await;
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        commit_to_main(&path);

        let err = store.init_bare("alice", "kibotos", 2).await.unwrap_err();
        assert!(matches!(&err, Error::Occupied(p) if *p == path), "{err:?}");
        assert!(!store.is_empty("alice", "kibotos").await.unwrap());
    }

    #[tokio::test]
    async fn init_bare_replaces_a_stale_temp_dir() {
        let (dir, store) = store().await;
        let temp = dir.path().join("repos/alice/.tmp-7.git");
        std::fs::create_dir_all(temp.join("objects")).unwrap();
        std::fs::write(temp.join("junk"), "x").unwrap();

        store.init_bare("alice", "kibotos", 7).await.unwrap();
        assert!(store.is_empty("alice", "kibotos").await.unwrap());
        assert!(!temp.exists());
    }

    #[tokio::test]
    async fn init_bare_rejects_invalid_names_before_touching_disk() {
        let (dir, store) = store().await;
        assert!(matches!(
            store.init_bare("alice", "../x", 1).await,
            Err(Error::Name(_))
        ));
        assert_eq!(
            std::fs::read_dir(dir.path().join("repos")).unwrap().count(),
            0
        );
    }

    #[tokio::test]
    async fn remove_deletes_the_repo_and_is_idempotent() {
        let (dir, store) = store().await;
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        commit_to_main(&path);

        store.remove("alice", "kibotos", 1).await.unwrap();
        assert!(!path.exists());
        assert_eq!(
            std::fs::read_dir(dir.path().join("repos/alice"))
                .unwrap()
                .count(),
            0
        );
        store.remove("alice", "kibotos", 1).await.unwrap();
        store.remove("bob", "never", 2).await.unwrap();
    }

    #[tokio::test]
    async fn remove_finishes_a_crashed_remove() {
        let (dir, store) = store().await;
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        let trash = dir.path().join("repos/alice/.trash-1.git");
        std::fs::rename(&path, &trash).unwrap();

        store.remove("alice", "kibotos", 1).await.unwrap();
        assert!(!trash.exists());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn remove_clears_old_trash_before_moving_the_repo() {
        let (dir, store) = store().await;
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        let trash = dir.path().join("repos/alice/.trash-1.git");
        std::fs::create_dir_all(trash.join("objects")).unwrap();

        store.remove("alice", "kibotos", 1).await.unwrap();
        assert!(!trash.exists());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn create_after_remove_starts_empty() {
        let (_dir, store) = store().await;
        let path = store.init_bare("alice", "kibotos", 1).await.unwrap();
        commit_to_main(&path);
        store.remove("alice", "kibotos", 1).await.unwrap();

        store.init_bare("alice", "kibotos", 2).await.unwrap();
        assert!(store.is_empty("alice", "kibotos").await.unwrap());
    }
}
