use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Stdio;

use bytes::Bytes;
use kibotos_core::ci::ClaimedJob;
use rustix::process::{Pid, Signal, kill_process_group};
use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::job::Exit;

const READ: usize = 8 * 1024;

fn unpack(source: &Bytes, root: &Path) -> std::io::Result<()> {
    for dir in ["home", "tmp"] {
        std::fs::create_dir_all(root.join(dir))?;
    }
    let mut archive = tar::Archive::new(source.as_ref());
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.unpack_in(root)? {
            let path = entry.path()?.display().to_string();
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{path} escapes the work directory"),
            ));
        }
    }
    Ok(())
}

pub async fn run(
    job: &ClaimedJob,
    source: Bytes,
    output: mpsc::Sender<Vec<u8>>,
    stop: CancellationToken,
) -> Exit {
    let root = match tempfile::tempdir() {
        Ok(root) => root,
        Err(err) => return Exit::Error(format!("could not make a work directory: {err}")),
    };
    let path = root.path().to_owned();
    match tokio::task::spawn_blocking(move || unpack(&source, &path)).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => return Exit::Error(format!("could not unpack the source: {err}")),
        Err(err) => return Exit::Error(format!("could not unpack the source: {err}")),
    }
    let exit = spawn(job, root.path(), output, stop).await;
    if let Err(err) = root.close() {
        tracing::warn!(%err, job = job.id, "could not remove the work directory");
    }
    exit
}

async fn spawn(
    job: &ClaimedJob,
    root: &Path,
    output: mpsc::Sender<Vec<u8>>,
    stop: CancellationToken,
) -> Exit {
    let (writer, mut reader) = match pipe::pipe() {
        Ok(pipe) => pipe,
        Err(err) => return Exit::Error(format!("could not open a pipe: {err}")),
    };
    let child = writer.into_blocking_fd().and_then(|fd| {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg(&job.script)
            .current_dir(root.join("workspace"))
            .env_clear()
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
            .env("LANG", "C.UTF-8")
            .env("HOME", root.join("home"))
            .env("TMPDIR", root.join("tmp"))
            .envs(&job.env)
            .stdin(Stdio::null())
            .stdout(Stdio::from(fd.try_clone()?))
            .stderr(Stdio::from(fd))
            .process_group(0)
            .kill_on_drop(true);
        command.spawn()
    });
    let mut child = match child {
        Ok(child) => child,
        Err(err) => return Exit::Error(format!("could not start sh: {err}")),
    };
    let group = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(Pid::from_raw);
    let pump = tokio::spawn(async move {
        let mut buf = vec![0; READ];
        while let Ok(read) = reader.read(&mut buf).await {
            if read == 0 || output.send(buf[..read].to_vec()).await.is_err() {
                break;
            }
        }
    });
    let status = tokio::select! {
        status = child.wait() => Some(status),
        () = stop.cancelled() => None,
    };
    if let Some(group) = group {
        let _ = kill_process_group(group, Signal::KILL);
    }
    let Some(status) = status else {
        let _ = child.wait().await;
        let _ = pump.await;
        return Exit::Stopped;
    };
    let _ = pump.await;
    match status {
        Ok(status) => Exit::Code(
            status
                .code()
                .or_else(|| status.signal().map(|signal| 128 + signal))
                .unwrap_or(-1),
        ),
        Err(err) => Exit::Error(format!("waiting for sh failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use super::*;

    fn job(script: &str) -> ClaimedJob {
        ClaimedJob {
            id: 1,
            attempt: 1,
            name: "build".into(),
            image: "unused".into(),
            script: kibotos_core::ci::script(&[script.to_owned()]),
            env: BTreeMap::from([("MODE".to_owned(), "release".to_owned())]),
            timeout_secs: 60,
            next_seq: 0,
        }
    }

    fn source(files: &[(&str, &str)]) -> Bytes {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, text) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(text.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, path, text.as_bytes()).unwrap();
        }
        Bytes::from(tar.into_inner().unwrap())
    }

    async fn go(script: &str, stop: CancellationToken) -> (Exit, String) {
        let (sender, mut receiver) = mpsc::channel(16);
        let job = job(script);
        let exit = run(
            &job,
            source(&[("workspace/README.md", "hello\n")]),
            sender,
            stop,
        )
        .await;
        let mut text = Vec::new();
        while let Some(chunk) = receiver.recv().await {
            text.extend(chunk);
        }
        (exit, String::from_utf8(text).unwrap())
    }

    #[tokio::test]
    async fn exit_codes_and_merged_output_come_back() {
        let (exit, text) = go(
            "cat README.md; echo oops >&2; exit 3",
            CancellationToken::new(),
        )
        .await;
        assert_eq!(exit, Exit::Code(3));
        assert_eq!(
            text,
            "$ cat README.md; echo oops >&2; exit 3\nhello\noops\n"
        );
        let (exit, _) = go("true", CancellationToken::new()).await;
        assert_eq!(exit, Exit::Code(0));
        let (exit, _) = go("kill -TERM $$", CancellationToken::new()).await;
        assert_eq!(exit, Exit::Code(143));
    }

    #[tokio::test]
    async fn the_environment_is_cleared_but_for_the_job_and_the_basics() {
        let (exit, text) = go("env | sort", CancellationToken::new()).await;
        assert_eq!(exit, Exit::Code(0));
        let names: Vec<&str> = text
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once('=').map(|(name, _)| name))
            .filter(|name| !matches!(*name, "PWD" | "SHLVL" | "_" | "OLDPWD"))
            .collect();
        assert_eq!(names, ["HOME", "LANG", "MODE", "PATH", "TMPDIR"], "{text}");
        assert!(text.contains("MODE=release"), "{text}");
    }

    #[tokio::test]
    async fn stopping_kills_the_whole_process_group() {
        let stop = CancellationToken::new();
        let (sender, mut receiver) = mpsc::channel(16);
        let job = job("sleep 300 & echo $!; wait");
        let source = source(&[("workspace/x", "x")]);
        let running = tokio::spawn({
            let stop = stop.clone();
            async move { run(&job, source, sender, stop).await }
        });
        let mut text = String::new();
        while !text.ends_with('\n') || text.lines().count() < 2 {
            let chunk = receiver.recv().await.unwrap();
            text.push_str(&String::from_utf8(chunk).unwrap());
        }
        let grandchild: i32 = text.lines().nth(1).unwrap().trim().parse().unwrap();
        stop.cancel();
        let exit = tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(exit, Exit::Stopped);
        let pid = Pid::from_raw(grandchild).unwrap();
        let mut gone = false;
        for _ in 0..50 {
            if rustix::process::test_kill_process(pid).is_err() {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(gone, "the background sleep {grandchild} outlived the stop");
    }

    #[test]
    fn unpack_refuses_paths_that_escape() {
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        let name = b"../escape";
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name);
        header.set_cksum();
        tar.append(&header, &b"x"[..]).unwrap();
        let bytes = Bytes::from(tar.into_inner().unwrap());
        let root = tempfile::tempdir().unwrap();
        let inner = root.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        assert!(unpack(&bytes, &inner).is_err());
        assert!(!root.path().join("escape").exists());
    }
}
