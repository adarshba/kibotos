use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use bytes::Bytes;
use kibotos_core::ci::{self, Claim, ClaimedJob, Finish, LogRequest};
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::sync::CancellationToken;

use crate::client::{Client, Failure};
use crate::docker::Docker;
use crate::process;

const HEARTBEAT: Duration = Duration::from_secs(5);
const FLUSH: Duration = Duration::from_millis(250);
const BATCH: usize = 16 * 1024;
const MAX_HELD: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Stopped,
    Error(String),
}

#[derive(Clone)]
pub enum Executor {
    Docker(Docker),
    Process,
}

impl Executor {
    async fn run(
        &self,
        job: &ClaimedJob,
        source: Bytes,
        output: mpsc::Sender<Vec<u8>>,
        stop: CancellationToken,
    ) -> Exit {
        match self {
            Executor::Docker(docker) => docker.run(job, source, output, stop).await,
            Executor::Process => process::run(job, source, output, stop).await,
        }
    }
}

const RUNNING: u8 = 0;
const TIMED_OUT: u8 = 1;
const SERVER: u8 = 2;

struct Stop {
    token: CancellationToken,
    why: AtomicU8,
}

impl Stop {
    fn fire(&self, why: u8) {
        let _ = self
            .why
            .compare_exchange(RUNNING, why, Ordering::SeqCst, Ordering::SeqCst);
        self.token.cancel();
    }

    fn why(&self) -> u8 {
        self.why.load(Ordering::SeqCst)
    }
}

fn ready(buf: &[u8]) -> usize {
    let mut end = buf.len();
    let tail = &buf[end.saturating_sub(4)..];
    if let Some(lead) = tail.iter().rposition(|&b| b & 0xC0 != 0x80) {
        let at = end - tail.len() + lead;
        let need = match buf[at] {
            b if b >= 0xF0 => 4,
            b if b >= 0xE0 => 3,
            b if b >= 0xC0 => 2,
            _ => 1,
        };
        if end - at < need {
            end = at;
        }
    }
    if buf[..end].last() == Some(&b'\r') {
        end -= 1;
    }
    if let Some(escape) = buf[..end].iter().rposition(|&b| b == 0x1b)
        && end - escape <= MAX_HELD
        && !complete(&buf[escape..end])
    {
        end = escape;
    }
    end
}

fn complete(escape: &[u8]) -> bool {
    match escape.get(1) {
        None => false,
        Some(b'[') => escape[2..].iter().any(|b| (0x40..=0x7e).contains(b)),
        Some(b']' | b'P' | b'X' | b'^' | b'_') => escape[2..].contains(&0x07),
        Some(0x20..=0x2f) => escape[2..].iter().any(|b| (0x30..=0x7e).contains(b)),
        Some(_) => true,
    }
}

struct Log<'a> {
    client: &'a Client,
    job: &'a ClaimedJob,
    stop: &'a Stop,
    seq: i32,
    full: bool,
}

fn pieces(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let (piece, tail) = rest.split_at(rest.floor_char_boundary(ci::MAX_CHUNK));
        rest = tail;
        Some(piece)
    })
}

impl Log<'_> {
    async fn post(&mut self, bytes: &[u8]) {
        let text = ci::clean(&String::from_utf8_lossy(bytes));
        for piece in pieces(&text) {
            self.send(piece).await;
        }
    }

    async fn send(&mut self, text: &str) {
        if self.full || self.stop.why() == SERVER {
            return;
        }
        let request = LogRequest {
            attempt: self.job.attempt,
            seq: self.seq,
            text: text.to_owned(),
        };
        match self.client.log(self.job.id, &request).await {
            Ok(receipt) => {
                self.seq += 1;
                self.full = receipt.truncated;
            }
            Err(err @ Failure::Refused { .. }) => {
                tracing::info!(job = self.job.id, %err, "stopping the job");
                self.stop.fire(SERVER);
            }
            Err(err) => {
                tracing::warn!(job = self.job.id, %err, "a log chunk was lost");
                self.seq += 1;
            }
        }
    }

    async fn pump(&mut self, mut output: mpsc::Receiver<Vec<u8>>) {
        let mut buf: Vec<u8> = Vec::new();
        let mut flush = tokio::time::interval(FLUSH);
        flush.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                chunk = output.recv() => match chunk {
                    Some(chunk) => {
                        buf.extend(chunk);
                        if buf.len() < BATCH {
                            continue;
                        }
                    }
                    None => break,
                },
                _ = flush.tick() => {}
            }
            let end = ready(&buf);
            let rest = buf.split_off(end);
            let sent = std::mem::replace(&mut buf, rest);
            self.post(&sent).await;
        }
        let sent = std::mem::take(&mut buf);
        self.post(&sent).await;
    }
}

fn spoken(seconds: i32) -> String {
    match (seconds / 3600, seconds % 3600 / 60, seconds % 60) {
        (0, minutes, 0) => format!("{minutes}m"),
        (0, 0, seconds) => format!("{seconds}s"),
        (hours, 0, 0) => format!("{hours}h"),
        (hours, minutes, 0) => format!("{hours}h{minutes}m"),
        _ => format!("{seconds}s"),
    }
}

pub async fn run(client: Client, executor: Executor, claim: Claim, kill: CancellationToken) {
    let job = claim.job;
    let stop = Arc::new(Stop {
        token: kill.child_token(),
        why: AtomicU8::new(RUNNING),
    });
    tracing::info!(job = job.id, attempt = job.attempt, name = %job.name, repo = %claim.repo, "job started");
    let deadline =
        Instant::now() + Duration::from_secs(u64::try_from(job.timeout_secs).unwrap_or(0));
    let beat = tokio::spawn({
        let (client, stop, id, attempt) = (client.clone(), stop.clone(), job.id, job.attempt);
        async move {
            let mut every = tokio::time::interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
            loop {
                tokio::select! {
                    () = stop.token.cancelled() => return,
                    () = tokio::time::sleep_until(deadline) => {
                        stop.fire(TIMED_OUT);
                        return;
                    }
                    _ = every.tick() => {}
                }
                match client.heartbeat(id, attempt).await {
                    Ok(_) => {}
                    Err(err) if err.refused() => {
                        tracing::info!(job = id, %err, "stopping the job");
                        stop.fire(SERVER);
                        return;
                    }
                    Err(err) => tracing::warn!(job = id, %err, "heartbeat failed"),
                }
            }
        }
    });
    let mut log = Log {
        client: &client,
        job: &job,
        stop: &stop,
        seq: job.next_seq,
        full: false,
    };
    let exit = match client.source(job.id, job.attempt).await {
        Ok(source) => {
            let (sender, receiver) = mpsc::channel(64);
            let running = executor.run(&job, source, sender, stop.token.clone());
            let (exit, ()) = tokio::join!(running, log.pump(receiver));
            exit
        }
        Err(err) if err.refused() => {
            stop.fire(SERVER);
            Exit::Stopped
        }
        Err(err) => Exit::Error(format!("could not fetch the source: {err}")),
    };
    let why = stop.why();
    stop.token.cancel();
    let _ = beat.await;
    let exit_code = match (exit, why) {
        (_, SERVER) => {
            tracing::info!(job = job.id, "job stopped by the server");
            return;
        }
        (Exit::Stopped, TIMED_OUT) => {
            let line = format!("\nkibotos: timed out after {}\n", spoken(job.timeout_secs));
            log.post(line.as_bytes()).await;
            None
        }
        (Exit::Stopped, _) => {
            tracing::info!(job = job.id, "job stopped; its lease will expire");
            return;
        }
        (Exit::Error(reason), _) => {
            log.post(format!("\nkibotos: {reason}\n").as_bytes()).await;
            None
        }
        (Exit::Code(code), _) => Some(code),
    };
    let finish = Finish {
        attempt: job.attempt,
        exit_code,
    };
    match client.finish(job.id, finish).await {
        Ok(()) => tracing::info!(job = job.id, ?exit_code, "job finished"),
        Err(err) => tracing::warn!(job = job.id, %err, "could not report the job's end"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_holds_back_split_utf8_escapes_and_a_trailing_cr() {
        let cases: [(&[u8], usize); 10] = [
            (b"plain\n", 6),
            ("caf\u{e9}".as_bytes(), 5),
            (&"caf\u{e9}".as_bytes()[..4], 3),
            (&"\u{2713}".as_bytes()[..2], 0),
            (b"line\r", 4),
            (b"red \x1b[3", 4),
            (b"red \x1b[31m", 9),
            (b"t \x1b]0;title", 2),
            (b"t \x1b]0;title\x07", 12),
            (b"x \x1b", 2),
        ];
        for (buf, want) in cases {
            assert_eq!(ready(buf), want, "{buf:?}");
        }
        let long = [b"\x1b]".as_slice(), &[b'a'; MAX_HELD + 1]].concat();
        assert_eq!(
            ready(&long),
            long.len(),
            "an endless escape is not held forever"
        );
    }

    #[test]
    fn output_that_grows_when_made_utf8_posts_in_chunks_the_server_accepts() {
        let raw = vec![0xff; 24 * 1024];
        let text = ci::clean(&String::from_utf8_lossy(&raw));
        assert!(text.len() > ci::MAX_CHUNK);
        let sent: Vec<&str> = pieces(&text).collect();
        assert!(sent.iter().all(|piece| piece.len() <= ci::MAX_CHUNK));
        assert_eq!(sent.concat(), text);
        assert_eq!(pieces("").count(), 0);
    }

    #[test]
    fn timeouts_read_like_the_config() {
        assert_eq!(spoken(1200), "20m");
        assert_eq!(spoken(5400), "1h30m");
        assert_eq!(spoken(7200), "2h");
        assert_eq!(spoken(90), "90s");
    }
}
