use std::fmt;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderValue, RETRY_AFTER};
use reqwest::redirect::Policy;
use reqwest::{StatusCode, Url};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use thiserror::Error;

use crate::engine::Invalid;
use crate::map;

const TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PAGE_LIMIT: &str = "100";
const MAX_THROTTLED: u32 = 6;
const MAX_FAILED: u32 = 3;
const MAX_WAIT: Duration = Duration::from_secs(60);
const MAX_EXCERPT: usize = 200;
pub const MAX_TOKEN: usize = 4096;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Bitbucket rejected the token (401)")]
    Unauthorized,
    #[error("the token may not read {0} (403)")]
    Forbidden(String),
    #[error("{0} was not found (404)")]
    NotFound(String),
    #[error("Bitbucket kept answering 429 for {0}")]
    RateLimited(String),
    #[error("Bitbucket answered {0} for {1}")]
    Status(u16, String),
    #[error("Bitbucket could not be reached: {0}")]
    Http(String),
    #[error("{0} returned an unexpected shape: {1}")]
    Decode(String, String),
    #[error("{0} returned the same page twice")]
    PageLoop(String),
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Git(#[from] kibotos_git::Error),
    #[error(transparent)]
    Db(#[from] kibotos_db::Error),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn parse(text: &str) -> Result<Self, Invalid> {
        if text.is_empty() {
            return Err(Invalid::new("token", "token is required"));
        }
        if text.len() > MAX_TOKEN {
            return Err(Invalid::new(
                "token",
                format!("token must be at most {MAX_TOKEN} characters"),
            ));
        }
        if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(Invalid::new(
                "token",
                "token must not contain spaces or control characters",
            ));
        }
        Ok(Self(text.to_owned()))
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    base: Url,
    token: Secret,
    unit: Duration,
    attempts: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub values: Vec<T>,
    #[serde(default = "yes")]
    pub is_last_page: bool,
    #[serde(default)]
    pub next_page_start: Option<u32>,
    #[serde(default)]
    pub start: u32,
    #[serde(default)]
    pub limit: u32,
}

fn yes() -> bool {
    true
}

impl Client {
    pub fn new(base: Url, token: Secret) -> Result<Self, Error> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .redirect(Policy::none())
            .no_proxy()
            .timeout(TIMEOUT)
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|err| Error::Http(err.to_string()))?;
        Ok(Self {
            http,
            base,
            token,
            unit: Duration::from_secs(1),
            attempts: MAX_FAILED,
        })
    }

    #[must_use]
    pub fn backoff(mut self, unit: Duration) -> Self {
        self.unit = unit;
        self
    }

    #[must_use]
    pub fn attempts(mut self, attempts: u32) -> Self {
        self.attempts = attempts;
        self
    }

    #[must_use]
    pub fn base(&self) -> &Url {
        &self.base
    }

    #[must_use]
    pub fn token(&self) -> &Secret {
        &self.token
    }

    fn url(&self, path: &str) -> Result<Url, Error> {
        let base = self.base.as_str().trim_end_matches('/');
        Url::parse(&format!("{base}{path}")).map_err(|err| Error::Http(err.to_string()))
    }

    pub async fn get<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<T, Error> {
        let url = self.url(path)?;
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", self.token.expose()))
            .map_err(|_| Error::Unauthorized)?;
        bearer.set_sensitive(true);
        let (mut throttled, mut failed) = (0, 0);
        loop {
            let sent = self
                .http
                .get(url.clone())
                .header(AUTHORIZATION, bearer.clone())
                .query(query)
                .send()
                .await;
            let res = match sent {
                Ok(res) => res,
                Err(err) => {
                    failed += 1;
                    if failed >= self.attempts {
                        return Err(Error::Http(describe(&err)));
                    }
                    tokio::time::sleep(self.wait(failed)).await;
                    continue;
                }
            };
            let status = res.status();
            if status.is_success() {
                let bytes = res
                    .bytes()
                    .await
                    .map_err(|err| Error::Http(describe(&err)))?;
                return serde_json::from_slice(&bytes)
                    .map_err(|err| Error::Decode(path.to_owned(), err.to_string()));
            }
            match status {
                StatusCode::UNAUTHORIZED => return Err(Error::Unauthorized),
                StatusCode::FORBIDDEN => return Err(Error::Forbidden(path.to_owned())),
                StatusCode::NOT_FOUND => return Err(Error::NotFound(path.to_owned())),
                StatusCode::TOO_MANY_REQUESTS => {
                    throttled += 1;
                    if throttled >= MAX_THROTTLED {
                        return Err(Error::RateLimited(path.to_owned()));
                    }
                    let asked = res
                        .headers()
                        .get(RETRY_AFTER)
                        .and_then(|value| value.to_str().ok()?.trim().parse().ok())
                        .map(Duration::from_secs);
                    tokio::time::sleep(asked.unwrap_or_else(|| self.wait(throttled)).min(MAX_WAIT))
                        .await;
                }
                status if status.is_server_error() => {
                    failed += 1;
                    if failed >= self.attempts {
                        return Err(Error::Status(
                            status.as_u16(),
                            excerpt(path, res, &self.token).await,
                        ));
                    }
                    tokio::time::sleep(self.wait(failed)).await;
                }
                status => {
                    return Err(Error::Status(
                        status.as_u16(),
                        excerpt(path, res, &self.token).await,
                    ));
                }
            }
        }
    }

    pub async fn all<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, &str)],
    ) -> Result<Vec<T>, Error> {
        let mut values = Vec::new();
        let mut start: u32 = 0;
        loop {
            let at = start.to_string();
            let mut paged = query.to_vec();
            paged.extend([("start", at.as_str()), ("limit", PAGE_LIMIT)]);
            let page: Page<T> = self.get(path, &paged).await?;
            values.extend(page.values);
            match page.next_page_start {
                _ if page.is_last_page => return Ok(values),
                Some(next) if next > start => start = next,
                _ => return Err(Error::PageLoop(path.to_owned())),
            }
        }
    }

    fn wait(&self, attempt: u32) -> Duration {
        self.unit
            .saturating_mul(1 << attempt.saturating_sub(1).min(6))
            .min(MAX_WAIT)
    }
}

fn describe(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

async fn excerpt(path: &str, res: reqwest::Response, token: &Secret) -> String {
    let body = res.text().await.unwrap_or_default();
    let cut = map::cut(&map::redact(&body, token.expose()), MAX_EXCERPT);
    format!("{path}: {}", cut.trim())
}

#[derive(Debug, Clone, Deserialize)]
pub struct Properties {
    pub version: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Project {
    pub id: i64,
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub public: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectRef {
    pub key: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Link {
    pub href: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Links {
    #[serde(default)]
    pub clone: Vec<Link>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Repository {
    pub id: i64,
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub links: Links,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    #[serde(default)]
    pub id: Option<i64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub email_address: Option<String>,
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PullStatus {
    Open,
    Merged,
    Declined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReviewStatus {
    Unapproved,
    NeedsWork,
    Approved,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefRepository {
    pub id: i64,
    pub slug: String,
    #[serde(default)]
    pub project: ProjectRef,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ref {
    pub id: String,
    pub display_id: String,
    pub latest_commit: String,
    pub repository: RefRepository,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Participant {
    #[serde(default)]
    pub user: User,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub approved: bool,
    #[serde(default)]
    pub status: Option<ReviewStatus>,
    #[serde(default)]
    pub last_reviewed_commit: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub state: PullStatus,
    #[serde(default)]
    pub draft: bool,
    pub created_date: i64,
    pub updated_date: i64,
    #[serde(default)]
    pub closed_date: Option<i64>,
    pub author: Participant,
    #[serde(default)]
    pub reviewers: Vec<Participant>,
    #[serde(default)]
    pub participants: Vec<Participant>,
    pub from_ref: Ref,
    pub to_ref: Ref,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Action {
    Commented,
    Approved,
    Unapproved,
    Reviewed,
    Merged,
    Declined,
    Reopened,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommitRef {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Activity {
    pub id: i64,
    pub created_date: i64,
    #[serde(default)]
    pub user: User,
    pub action: Action,
    #[serde(default)]
    pub comment: Option<Comment>,
    #[serde(default)]
    pub comment_action: Option<String>,
    #[serde(default)]
    pub comment_anchor: Option<Anchor>,
    #[serde(default)]
    pub commit: Option<CommitRef>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Severity {
    #[default]
    Normal,
    Blocker,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum State {
    #[default]
    Open,
    Resolved,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: i64,
    pub text: String,
    #[serde(default)]
    pub author: User,
    pub created_date: i64,
    pub updated_date: i64,
    #[serde(default)]
    pub severity: Severity,
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub resolved_date: Option<i64>,
    #[serde(default)]
    pub resolver: Option<User>,
    #[serde(default)]
    pub comments: Vec<Comment>,
    #[serde(default)]
    pub tasks: Vec<LegacyTask>,
    #[serde(default)]
    pub anchor: Option<Anchor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FileType {
    From,
    To,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LineType {
    Added,
    Context,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub path: String,
    #[serde(default)]
    pub src_path: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub line_type: Option<LineType>,
    #[serde(default)]
    pub file_type: Option<FileType>,
    #[serde(default)]
    pub from_hash: Option<String>,
    #[serde(default)]
    pub to_hash: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyTask {
    pub id: i64,
    pub text: String,
    #[serde(default)]
    pub state: State,
    #[serde(default)]
    pub author: User,
    pub created_date: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PermittedUser {
    pub user: User,
    pub permission: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Group {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PermittedGroup {
    pub group: Group,
    pub permission: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MatcherType {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefMatcher {
    pub id: String,
    #[serde(default)]
    pub display_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: MatcherType,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefRestriction {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub matcher: RefMatcher,
    #[serde(default)]
    pub users: Vec<User>,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub access_keys: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCondition {
    pub id: i64,
    pub source_ref_matcher: RefMatcher,
    pub target_ref_matcher: RefMatcher,
    #[serde(default)]
    pub reviewers: Vec<User>,
    #[serde(default)]
    pub reviewer_groups: Vec<serde_json::Value>,
    #[serde(default)]
    pub required_approvals: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Threshold {
    #[default]
    Off,
    Count(u32),
    Setting {
        #[serde(default)]
        enabled: bool,
        #[serde(default, deserialize_with = "number")]
        count: u32,
    },
}

impl Threshold {
    #[must_use]
    pub fn count(self) -> u32 {
        match self {
            Threshold::Off | Threshold::Setting { enabled: false, .. } => 0,
            Threshold::Count(count) | Threshold::Setting { count, .. } => count,
        }
    }
}

fn number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Int(u32),
        Text(String),
    }
    match Number::deserialize(deserializer)? {
        Number::Int(count) => Ok(count),
        Number::Text(text) => text.trim().parse().map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestSettings {
    #[serde(default)]
    pub required_approvers: Threshold,
    #[serde(default)]
    pub required_all_tasks_complete: bool,
    #[serde(default)]
    pub required_successful_builds: Threshold,
    #[serde(default)]
    pub required_all_approvers: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    pub display_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_hides_in_debug_and_refuses_blank_or_spaced_tokens() {
        let secret = Secret::parse("abc123").unwrap();
        assert_eq!(format!("{secret:?}"), "***");
        assert_eq!(secret.expose(), "abc123");
        for bad in ["", "a b", "a\nb", "a\u{0}b"] {
            assert_eq!(Secret::parse(bad).unwrap_err().field, "token", "{bad:?}");
        }
        assert!(Secret::parse(&"a".repeat(MAX_TOKEN)).is_ok());
        assert!(Secret::parse(&"a".repeat(MAX_TOKEN + 1)).is_err());
    }

    #[test]
    fn approver_settings_read_as_numbers_objects_or_text() {
        for (text, want) in [
            ("{}", 0),
            (r#"{"requiredApprovers": 2}"#, 2),
            (r#"{"requiredApprovers": {"enabled": true, "count": 3}}"#, 3),
            (
                r#"{"requiredApprovers": {"enabled": true, "count": "4"}}"#,
                4,
            ),
            (
                r#"{"requiredApprovers": {"enabled": false, "count": 4}}"#,
                0,
            ),
        ] {
            let settings: PullRequestSettings = serde_json::from_str(text).unwrap();
            assert_eq!(settings.required_approvers.count(), want, "{text}");
        }
    }

    #[test]
    fn unknown_activity_actions_and_severities_are_kept_as_other() {
        let activity: Activity = serde_json::from_str(
            r#"{"id": 1, "createdDate": 5, "action": "RESCOPED", "user": {}}"#,
        )
        .unwrap();
        assert_eq!(activity.action, Action::Other);
        let comment: Comment = serde_json::from_str(
            r#"{"id": 1, "text": "x", "createdDate": 1, "updatedDate": 1, "severity": "LOUD"}"#,
        )
        .unwrap();
        assert_eq!(comment.severity, Severity::Other);
        assert_eq!(comment.author, User::default());
    }
}
