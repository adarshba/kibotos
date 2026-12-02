use std::time::Duration;

use bytes::Bytes;
use kibotos_core::ci::{Claim, Finish, Heartbeat, Lease, LogReceipt, LogRequest};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde::Deserialize;
use thiserror::Error;

const TIMEOUT: Duration = Duration::from_secs(30);
const SOURCE_TIMEOUT: Duration = Duration::from_mins(5);
const FIRST_RETRY: Duration = Duration::from_millis(500);
const MAX_RETRY: Duration = Duration::from_secs(8);
const RETRY_FOR: Duration = Duration::from_secs(45);

#[derive(Debug, Error)]
pub enum Failure {
    #[error("the server refused: {status} {code}")]
    Refused { status: StatusCode, code: String },
    #[error("the server did not answer: {0}")]
    Unreachable(String),
}

impl Failure {
    pub fn refused(&self) -> bool {
        matches!(self, Failure::Refused { .. })
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    error: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    code: String,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Client {
    pub fn new(server: &str, token: String) -> anyhow::Result<Self> {
        let url = reqwest::Url::parse(server).ok();
        anyhow::ensure!(
            url.is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host()),
            "KIBOTOS_SERVER_URL must be an http:// or https:// URL"
        );
        let secret = token.strip_prefix("kbr_").unwrap_or_default();
        anyhow::ensure!(
            !secret.is_empty() && secret.bytes().all(|b| b.is_ascii_alphanumeric()),
            "KIBOTOS_RUNNER_TOKEN is not a runner token: it must be kbr_ followed by letters and digits"
        );
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(concat!("kibotos-runner/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            base: format!("{}/api/v1/runner", server.trim_end_matches('/')),
            token,
        })
    }

    async fn once(&self, request: RequestBuilder) -> Result<Response, Failure> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|err| Failure::Unreachable(err.to_string()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            return Err(Failure::Unreachable(status.to_string()));
        }
        let code = response
            .json::<ErrorBody>()
            .await
            .map_or_else(|_| String::new(), |body| body.error.code);
        Err(Failure::Refused { status, code })
    }

    async fn send(&self, build: impl Fn() -> RequestBuilder) -> Result<Response, Failure> {
        let started = tokio::time::Instant::now();
        let mut wait = FIRST_RETRY;
        loop {
            match self.once(build()).await {
                Err(Failure::Unreachable(reason)) if started.elapsed() < RETRY_FOR => {
                    tracing::warn!(%reason, retry_in = ?wait, "server call failed");
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(MAX_RETRY);
                }
                done => return done,
            }
        }
    }

    pub async fn claim(&self) -> Result<Option<Claim>, Failure> {
        let response = self
            .once(self.http.post(format!("{}/claim", self.base)))
            .await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        response
            .json()
            .await
            .map(Some)
            .map_err(|err| Failure::Unreachable(err.to_string()))
    }

    pub async fn heartbeat(&self, job: i64, attempt: i32) -> Result<Lease, Failure> {
        let url = format!("{}/jobs/{job}/heartbeat", self.base);
        self.send(|| self.http.post(&url).json(&Heartbeat { attempt }))
            .await?
            .json()
            .await
            .map_err(|err| Failure::Unreachable(err.to_string()))
    }

    pub async fn log(&self, job: i64, request: &LogRequest) -> Result<LogReceipt, Failure> {
        let url = format!("{}/jobs/{job}/log", self.base);
        self.send(|| self.http.post(&url).json(request))
            .await?
            .json()
            .await
            .map_err(|err| Failure::Unreachable(err.to_string()))
    }

    pub async fn finish(&self, job: i64, finish: Finish) -> Result<(), Failure> {
        let url = format!("{}/jobs/{job}/finish", self.base);
        self.send(|| self.http.post(&url).json(&finish)).await?;
        Ok(())
    }

    pub async fn source(&self, job: i64, attempt: i32) -> Result<Bytes, Failure> {
        let url = format!("{}/jobs/{job}/source", self.base);
        self.send(|| {
            self.http
                .get(&url)
                .query(&[("attempt", attempt)])
                .timeout(SOURCE_TIMEOUT)
        })
        .await?
        .bytes()
        .await
        .map_err(|err| Failure::Unreachable(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "kbr_0123456789abcdefghijABCDEFGHIJ0123456789abc";

    #[test]
    fn a_config_that_can_never_reach_the_server_is_refused_up_front() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        assert!(Client::new("http://127.0.0.1:3000/", TOKEN.into()).is_ok());
        assert!(Client::new("https://ci.example.com", TOKEN.into()).is_ok());
        for server in ["127.0.0.1:3000", "ftp://example.com", "http://", ""] {
            let err = Client::new(server, TOKEN.into())
                .err()
                .map(|err| err.to_string());
            assert_eq!(
                err.as_deref(),
                Some("KIBOTOS_SERVER_URL must be an http:// or https:// URL"),
                "{server}"
            );
        }
        let logged = format!("INFO runner created\n{TOKEN}\n");
        for token in [
            "",
            "kbr_",
            "kbt_abc",
            TOKEN.strip_prefix("kbr_").unwrap(),
            &logged,
        ] {
            let err = Client::new("http://127.0.0.1:3000", token.to_owned())
                .err()
                .map(|err| err.to_string());
            assert!(
                err.as_deref().is_some_and(
                    |err| err.starts_with("KIBOTOS_RUNNER_TOKEN is not a runner token")
                ),
                "{token:?}: {err:?}"
            );
        }
    }
}
