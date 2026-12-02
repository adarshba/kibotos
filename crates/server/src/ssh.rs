use std::collections::HashMap;
use std::fs::Permissions;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kibotos_core::{Role, permits};
use kibotos_db::ssh_keys::Signer;
use kibotos_git::{Mode, Service};
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use russh::keys::ssh_key::LineEnding;
use russh::keys::{Algorithm, HashAlg, PrivateKey};
use russh::server::{
    Auth as Verdict, ChannelOpenHandle, Config, Handler, Msg, Session, VerifiedPublicKey,
};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use tokio::net::TcpListener;
use tokio::process::Child;
use tokio::sync::OwnedSemaphorePermit;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::app::AppState;
use crate::auth::{self, Auth, Via};
use crate::error::AppError;

const USER: &str = "git";
const KEY_FILE: &str = "host_ed25519_key";

pub fn host_key(data_dir: &Path) -> Result<PrivateKey, russh::keys::Error> {
    let dir = data_dir.join("ssh");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(KEY_FILE);
    if !path.try_exists()? {
        let key = PrivateKey::random(&mut UnwrapErr(SysRng), Algorithm::Ed25519)?;
        let text = key.to_openssh(LineEnding::LF)?;
        let mut temp = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o600))
            .tempfile_in(&dir)?;
        temp.write_all(text.as_bytes())?;
        temp.as_file().sync_all()?;
        match std::fs::hard_link(temp.path(), &path) {
            Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err.into()),
            _ => {}
        }
    }
    Ok(PrivateKey::from_openssh(std::fs::read_to_string(&path)?)?)
}

pub async fn serve(
    listener: TcpListener,
    key: PrivateKey,
    state: AppState,
    shutdown: CancellationToken,
    tracker: TaskTracker,
) {
    let config = Arc::new(Config {
        keys: vec![key],
        methods: MethodSet::from(&[MethodKind::PublicKey][..]),
        auth_rejection_time: Duration::from_secs(1),
        auth_rejection_time_initial: Some(Duration::ZERO),
        inactivity_timeout: Some(Duration::from_mins(10)),
        ..Config::default()
    });
    loop {
        let accepted = tokio::select! {
            () = shutdown.cancelled() => break,
            accepted = listener.accept() => accepted,
        };
        let (socket, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(err) => {
                tracing::warn!(%err, "ssh accept failed");
                continue;
            }
        };
        let client = Client {
            state: state.clone(),
            peer,
            login: None,
            channels: HashMap::new(),
            protocol: false,
            tracker: tracker.clone(),
        };
        let config = config.clone();
        tracker.spawn(async move {
            let ended = match russh::server::run_stream(config, socket, client).await {
                Ok(session) => session.await,
                Err(err) => Err(err),
            };
            if let Err(err) = ended {
                tracing::debug!(%peer, %err, "ssh session ended with an error");
            }
        });
    }
}

#[derive(Debug, Clone)]
enum Login {
    User(Auth),
    Deploy {
        key: i64,
        repo_id: i64,
        read_only: bool,
    },
}

struct Client {
    state: AppState,
    peer: SocketAddr,
    login: Option<Login>,
    channels: HashMap<ChannelId, Channel<Msg>>,
    protocol: bool,
    tracker: TaskTracker,
}

impl Handler for Client {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Verdict, Self::Error> {
        let peer = self.peer;
        if user != USER {
            tracing::info!(%peer, user, "ssh login refused: user is not git");
            return Ok(Verdict::reject());
        }
        let fingerprint = key.public_key.fingerprint(HashAlg::Sha256).to_string();
        match kibotos_db::ssh_keys::find(&self.state.db, &fingerprint).await {
            Ok(Some(Signer::User { key, user })) => {
                tracing::info!(%peer, user = user.id, key, "ssh login");
                self.login = Some(Login::User(Auth {
                    user,
                    via: Via::Key { id: key },
                }));
                Ok(Verdict::Accept)
            }
            Ok(Some(Signer::Deploy {
                key,
                repo_id,
                read_only,
            })) => {
                tracing::info!(%peer, key, repo = repo_id, "ssh login with a deploy key");
                self.login = Some(Login::Deploy {
                    key,
                    repo_id,
                    read_only,
                });
                Ok(Verdict::Accept)
            }
            Ok(None) => {
                tracing::info!(%peer, %fingerprint, "ssh login refused: key not registered");
                Ok(Verdict::reject())
            }
            Err(err) => {
                tracing::error!(%peer, %err, "ssh login failed: looking up the key");
                Ok(Verdict::reject())
            }
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        self.channels.remove(&channel);
        std::future::ready(Ok(()))
    }

    fn env_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        value: &str,
        session: &mut Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        let replied = if name == "GIT_PROTOCOL" {
            self.protocol = value.split(':').any(|part| part == "version=2");
            session.channel_success(channel)
        } else {
            session.channel_failure(channel)
        };
        std::future::ready(replied)
    }

    fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        let name = match &self.login {
            Some(Login::User(auth)) => auth.user.username.as_str(),
            Some(Login::Deploy { .. }) => "deploy key",
            None => "there",
        };
        let message = format!("Hi {name}, kibotos has no shell access");
        self.channels.remove(&channel);
        let replied = session
            .channel_success(channel)
            .and_then(|()| finish(session, channel, &message));
        std::future::ready(replied)
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        match self.start(channel, data).await {
            Ok(()) => Ok(()),
            Err(message) => {
                self.channels.remove(&channel);
                finish(session, channel, &message)
            }
        }
    }
}

impl Client {
    async fn start(&mut self, id: ChannelId, command: &[u8]) -> Result<(), String> {
        let login = self.login.clone().ok_or("sign in first")?;
        let Some((service, owner, name)) = parse_command(command) else {
            tracing::info!(peer = %self.peer, command = %String::from_utf8_lossy(command), "ssh command refused");
            return Err("only git-upload-pack and git-receive-pack are allowed".to_owned());
        };
        let state = &self.state;
        let (repo, identity) = match login {
            Login::User(auth) => {
                let Via::Key { id: key } = auth.via else {
                    return Err("sign in with a key".to_owned());
                };
                match auth::repo(state, Some(&auth), owner, name, service.action()).await {
                    Ok(access) => (
                        access.repo,
                        Identity::User {
                            id: auth.user.id,
                            key,
                        },
                    ),
                    Err(err) => {
                        tracing::info!(peer = %self.peer, user = auth.user.id, owner, name, service = service.as_str(), %err, "ssh git refused");
                        return Err(match err {
                            AppError::NotFound => format!("repository {owner}/{name} not found"),
                            AppError::Forbidden => {
                                format!("you have no write access to {owner}/{name}")
                            }
                            _ => "internal error".to_owned(),
                        });
                    }
                }
            }
            Login::Deploy {
                key,
                repo_id,
                read_only,
            } => {
                let repo = self
                    .deployed(key, repo_id, read_only, service, owner, name)
                    .await?;
                (repo, Identity::Deploy { key })
            }
        };
        let failed = |err: AppError| {
            tracing::error!(repo = repo.id, %err, "ssh git failed to start");
            "internal error".to_owned()
        };
        let repo_id = repo.id.to_string();
        let (identity_name, identity_value) = match identity {
            Identity::User { id, .. } => ("KIBOTOS_USER_ID", id.to_string()),
            Identity::Deploy { key } => ("KIBOTOS_DEPLOY_KEY_ID", key.to_string()),
        };
        let bin = state.hook.bin.to_string_lossy();
        let data_dir = state.hook.data_dir.to_string_lossy();
        let mut env = Vec::new();
        if self.protocol {
            env.push(("GIT_PROTOCOL", "version=2"));
        }
        if service == Service::ReceivePack {
            state
                .repos
                .ensure_hooks(&repo.owner, &repo.name)
                .await
                .map_err(|err| failed(err.into()))?;
            env.extend([
                ("KIBOTOS_BIN", &*bin),
                ("KIBOTOS_DATABASE_URL", state.hook.database_url.as_str()),
                ("KIBOTOS_REPO_ID", repo_id.as_str()),
                (identity_name, identity_value.as_str()),
                ("KIBOTOS_DATA_DIR", &*data_dir),
            ]);
        }
        let permit = state
            .git_slots
            .clone()
            .acquire_owned()
            .await
            .map_err(|err| failed(AppError::internal(err)))?;
        let child = state
            .repos
            .spawn(&repo.owner, &repo.name, service, Mode::Ssh, &env)
            .map_err(|err| failed(err.into()))?;
        let channel = self.channels.remove(&id).ok_or("no such channel")?;
        let (user, key) = match identity {
            Identity::User { id, key } => (Some(id), key),
            Identity::Deploy { key } => (None, key),
        };
        tracing::info!(peer = %self.peer, repo = repo.id, user, key, deploy = user.is_none(), service = service.as_str(), "git over ssh");
        self.tracker.spawn(pump(channel, child, permit, repo.id));
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum Identity {
    User { id: i64, key: i64 },
    Deploy { key: i64 },
}

impl Client {
    async fn deployed(
        &self,
        key: i64,
        repo_id: i64,
        read_only: bool,
        service: Service,
        owner: &str,
        name: &str,
    ) -> Result<kibotos_db::repos::Repo, String> {
        let missing = || format!("repository {owner}/{name} not found");
        if owner.contains('\0') || name.contains('\0') {
            return Err(missing());
        }
        let found = kibotos_db::repos::find(&self.state.db, owner, name, None)
            .await
            .map_err(|err| {
                tracing::error!(key, %err, "ssh git failed: looking up the repository");
                "internal error".to_owned()
            })?;
        let Some(access) = found.filter(|access| access.repo.id == repo_id) else {
            tracing::info!(peer = %self.peer, key, owner, name, "ssh git refused: the deploy key belongs to another repository");
            return Err(missing());
        };
        let role = if read_only {
            Role::Reporter
        } else {
            Role::Developer
        };
        if !permits(access.repo.visibility, Some(role), service.action()) {
            tracing::info!(peer = %self.peer, key, repo = repo_id, "ssh git refused: the deploy key is read-only");
            return Err("deploy key is read-only".to_owned());
        }
        Ok(access.repo)
    }
}

async fn pump(channel: Channel<Msg>, mut child: Child, _permit: OwnedSemaphorePermit, repo: i64) {
    let (mut read, write) = channel.split();
    let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return;
    };
    let input = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut read.make_reader(), &mut stdin).await;
    });
    let mut out = write.make_writer();
    let mut err = write.make_writer_ext(Some(1));
    let (sent, _) = tokio::join!(
        tokio::io::copy(&mut stdout, &mut out),
        tokio::io::copy(&mut stderr, &mut err)
    );
    let code = match child.wait().await {
        Ok(status) => status
            .code()
            .and_then(|code| u32::try_from(code).ok())
            .unwrap_or(1),
        Err(_) => 1,
    };
    if code != 0 || sent.is_err() {
        tracing::warn!(repo, code, sent = sent.is_ok(), "git over ssh failed");
    }
    input.abort();
    let _ = write.eof().await;
    let _ = write.exit_status(code).await;
    let _ = write.close().await;
}

fn finish(session: &mut Session, channel: ChannelId, message: &str) -> Result<(), russh::Error> {
    session.extended_data(channel, 1, format!("kibotos: {message}\n").into_bytes())?;
    session.exit_status_request(channel, 1)?;
    session.eof(channel)?;
    session.close(channel)
}

fn parse_command(command: &[u8]) -> Option<(Service, &str, &str)> {
    let command = std::str::from_utf8(command).ok()?;
    let (program, argument) = command.split_once(' ')?;
    let service = Service::parse(program)?;
    let path = match argument.strip_prefix('\'') {
        Some(rest) => rest.strip_suffix('\'')?,
        None => argument,
    };
    if path.contains(['\'', ' ', '\\', '\0']) {
        return None;
    }
    let path = path.strip_prefix('/').unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return None;
    }
    Some((service, owner, name))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    #[test]
    fn exec_accepts_git_commands_on_one_repo_path() {
        for (command, want) in [
            ("git-upload-pack 'alice/kibotos.git'", Service::UploadPack),
            ("git-upload-pack '/alice/kibotos.git'", Service::UploadPack),
            ("git-receive-pack 'alice/kibotos'", Service::ReceivePack),
            ("git-receive-pack /alice/kibotos.git", Service::ReceivePack),
            ("git-upload-pack alice/kibotos", Service::UploadPack),
        ] {
            assert_eq!(
                parse_command(command.as_bytes()),
                Some((want, "alice", "kibotos")),
                "{command}"
            );
        }
    }

    #[test]
    fn exec_refuses_anything_else() {
        for command in [
            "",
            "ls",
            "sh -c 'id'",
            "git-upload-archive 'alice/kibotos.git'",
            "git upload-pack 'alice/kibotos.git'",
            "git-upload-pack",
            "git-upload-pack 'alice/kibotos.git",
            "git-upload-pack 'alice/kibotos.git' extra",
            "git-upload-pack 'alice'",
            "git-upload-pack 'alice/a/b'",
            "git-upload-pack '/kibotos.git'",
            "git-upload-pack 'alice/'",
            "git-upload-pack 'alice/k'\\''x'",
        ] {
            assert_eq!(parse_command(command.as_bytes()), None, "{command:?}");
        }
        assert_eq!(parse_command(b"git-upload-pack '\xff/x'"), None);
    }

    #[test]
    fn host_key_is_created_once_private_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first = host_key(dir.path()).unwrap();
        let path = dir.path().join("ssh").join(KEY_FILE);
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(first.algorithm(), Algorithm::Ed25519);
        let again = host_key(dir.path()).unwrap();
        assert_eq!(first.public_key(), again.public_key());
        assert_eq!(
            std::fs::read_dir(dir.path().join("ssh")).unwrap().count(),
            1,
            "no temp files left behind"
        );
    }

    #[test]
    fn a_bad_host_key_stops_startup_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ssh").join(KEY_FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "not a key").unwrap();
        assert!(host_key(dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not a key");

        std::fs::set_permissions(&path, Permissions::from_mode(0o000)).unwrap();
        let unreadable = host_key(dir.path());
        std::fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        assert!(unreadable.is_err());
    }
}
