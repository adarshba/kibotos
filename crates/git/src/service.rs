use std::process::Stdio;

use kibotos_core::Action;
use tokio::process::{Child, Command};

use crate::{Error, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    UploadPack,
    ReceivePack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Advertise,
    Stateless,
    Ssh,
}

impl Service {
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "git-upload-pack" => Some(Self::UploadPack),
            "git-receive-pack" => Some(Self::ReceivePack),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UploadPack => "git-upload-pack",
            Self::ReceivePack => "git-receive-pack",
        }
    }

    #[must_use]
    pub fn action(self) -> Action {
        match self {
            Self::UploadPack => Action::Read,
            Self::ReceivePack => Action::Write,
        }
    }
}

pub(crate) fn git() -> Command {
    let mut command = Command::new("git");
    command
        .args(["-c", "transfer.fsckObjects=true"])
        .env_clear()
        .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

pub async fn version() -> Result<String, Error> {
    let output = git().arg("--version").output().await?;
    if !output.status.success() {
        return Err(Error::NoGit(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

impl Store {
    pub fn spawn(
        &self,
        owner: &str,
        name: &str,
        service: Service,
        mode: Mode,
        env: &[(&str, &str)],
    ) -> Result<Child, Error> {
        let path = self.path(owner, name)?;
        if !path.is_dir() {
            return Err(Error::Missing(path));
        }
        let mut command = git();
        command.arg(&service.as_str()["git-".len()..]);
        match mode {
            Mode::Advertise => command.args(["--stateless-rpc", "--advertise-refs"]),
            Mode::Stateless => command.arg("--stateless-rpc").stdin(Stdio::piped()),
            Mode::Ssh => command.stdin(Stdio::piped()),
        };
        command
            .arg(&path)
            .envs(env.iter().copied())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(command.spawn()?)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    async fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).await.unwrap();
        store.init_bare("alice", "kibotos", 1).await.unwrap();
        (dir, store)
    }

    #[test]
    fn services_parse_from_their_wire_names() {
        for service in [Service::UploadPack, Service::ReceivePack] {
            assert_eq!(Service::parse(service.as_str()), Some(service));
        }
        assert_eq!(Service::UploadPack.action(), Action::Read);
        assert_eq!(Service::ReceivePack.action(), Action::Write);
        for bad in ["", "upload-pack", "git-upload-archive", "git upload-pack"] {
            assert_eq!(Service::parse(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn version_reports_git() {
        assert!(version().await.unwrap().starts_with("git version "));
    }

    #[tokio::test]
    async fn advertise_lists_capabilities_of_an_empty_repo() {
        let (_dir, store) = store().await;
        let child = store
            .spawn(
                "alice",
                "kibotos",
                Service::ReceivePack,
                Mode::Advertise,
                &[],
            )
            .unwrap();
        let output = child.wait_with_output().await.unwrap();
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains("capabilities^{}"), "{text}");
        assert!(text.ends_with("0000"), "{text}");
    }

    #[tokio::test]
    async fn stateless_upload_pack_answers_a_v2_request() {
        let (_dir, store) = store().await;
        let mut child = store
            .spawn(
                "alice",
                "kibotos",
                Service::UploadPack,
                Mode::Stateless,
                &[("GIT_PROTOCOL", "version=2")],
            )
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"0014command=ls-refs\n0000").await.unwrap();
        drop(stdin);
        let mut out = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut out)
            .await
            .unwrap();
        assert!(child.wait().await.unwrap().success());
        assert_eq!(out, b"0000", "an empty repo has no refs");
    }

    #[tokio::test]
    async fn spawn_refuses_a_missing_repo_and_bad_names() {
        let (_dir, store) = store().await;
        let err = store
            .spawn("alice", "gone", Service::UploadPack, Mode::Ssh, &[])
            .unwrap_err();
        assert!(matches!(err, Error::Missing(_)), "{err:?}");
        let err = store
            .spawn("alice", "../x", Service::UploadPack, Mode::Ssh, &[])
            .unwrap_err();
        assert!(matches!(err, Error::Name(_)), "{err:?}");
    }
}
