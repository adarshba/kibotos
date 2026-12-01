use std::io;
use std::path::{Path, PathBuf};

use git2::{Repository, RepositoryInitOptions};
use kibotos_core::{NameError, validate_owner, validate_repo};
use rustix::fs::{Access, access};
use thiserror::Error;
use tokio::task::{self, JoinError};

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Name(#[from] NameError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Git(#[from] git2::Error),
    #[error("git task failed: {0}")]
    Join(#[from] JoinError),
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub async fn open(data_dir: &Path) -> Result<Self, Error> {
        let root = data_dir.join("repos");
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

    pub async fn init_bare(&self, owner: &str, name: &str) -> Result<PathBuf, Error> {
        let path = self.path(owner, name)?;
        let target = path.clone();
        task::spawn_blocking(move || {
            Repository::init_opts(
                &target,
                RepositoryInitOptions::new()
                    .bare(true)
                    .no_reinit(true)
                    .mkpath(true)
                    .external_template(false)
                    .initial_head("main"),
            )
        })
        .await??;
        Ok(path)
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

    #[tokio::test]
    async fn init_bare_creates_bare_repo_on_main() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        let path = store.init_bare("alice", "kibotos").await.unwrap();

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
    }

    #[tokio::test]
    async fn init_bare_refuses_existing_repo() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.init_bare("alice", "kibotos").await.unwrap();
        assert!(matches!(
            store.init_bare("alice", "kibotos").await,
            Err(Error::Git(_))
        ));
    }
}
