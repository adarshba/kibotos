use std::time::Duration;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::access::wire_enum;
use crate::ci::{PipelineStatus, Trigger};
use crate::{IssueState, PullState, Visibility};

pub const MAX_ATTEMPTS: u32 = 6;
pub const DISABLE_AFTER: i32 = 10;
const MAX_PAYLOAD: i32 = 256 * 1024;
pub const MAX_TEXT: i32 = MAX_PAYLOAD / 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    Ping,
    Push,
    PullRequest,
    Issue,
    Comment,
    Pipeline,
}

wire_enum!(HookEvent, "webhook event", {
    Ping => "ping",
    Push => "push",
    PullRequest => "pull_request",
    Issue => "issue",
    Comment => "comment",
    Pipeline => "pipeline",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HookAction {
    Opened,
    Edited,
    Synchronized,
    Closed,
    Reopened,
    Merged,
    Declined,
    Created,
    Completed,
}

wire_enum!(HookAction, "webhook action", {
    Opened => "opened",
    Edited => "edited",
    Synchronized => "synchronized",
    Closed => "closed",
    Reopened => "reopened",
    Merged => "merged",
    Declined => "declined",
    Created => "created",
    Completed => "completed",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryStatus {
    Pending,
    Delivering,
    Succeeded,
    Failed,
}

wire_enum!(DeliveryStatus, "delivery status", {
    Pending => "pending",
    Delivering => "delivering",
    Succeeded => "succeeded",
    Failed => "failed",
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Payload {
    pub repository: Repository,
    #[schema(required = true)]
    pub sender: Option<Sender>,
    #[serde(flatten)]
    pub subject: Subject,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Repository {
    pub id: i64,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum Sender {
    User { username: String },
    DeployKey { deploy_key: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum Subject {
    Ping {
        hook_id: i64,
    },
    Push {
        r#ref: String,
        #[schema(required = true)]
        before: Option<String>,
        #[schema(required = true)]
        after: Option<String>,
        #[schema(required = true)]
        head_commit: Option<CommitRef>,
    },
    PullRequest {
        action: HookAction,
        pull_request: PullRef,
    },
    Issue {
        action: HookAction,
        issue: IssueRef,
    },
    Comment {
        action: HookAction,
        comment: CommentRef,
    },
    Pipeline {
        action: HookAction,
        pipeline: PipelineRef,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CommitRef {
    pub id: String,
    pub message: String,
    pub author: CommitPerson,
    #[serde(with = "time::serde::rfc3339")]
    pub timestamp: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CommitPerson {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PullRef {
    pub number: i64,
    pub title: String,
    pub body: String,
    pub state: PullState,
    pub source_branch: String,
    pub target_branch: String,
    pub head_sha: String,
    #[schema(required = true)]
    pub merge_sha: Option<String>,
    #[schema(required = true)]
    pub author: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IssueRef {
    pub number: i64,
    pub title: String,
    pub body: String,
    pub state: IssueState,
    #[schema(required = true)]
    pub author: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Thread {
    Issue,
    PullRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CommentRef {
    pub id: i64,
    pub body: String,
    #[schema(required = true)]
    pub author: Option<String>,
    pub on: Thread,
    pub number: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PipelineRef {
    pub id: i64,
    pub r#ref: String,
    pub commit_sha: String,
    pub status: PipelineStatus,
    pub trigger: Trigger,
}

impl Subject {
    #[must_use]
    pub fn event(&self) -> HookEvent {
        match self {
            Subject::Ping { .. } => HookEvent::Ping,
            Subject::Push { .. } => HookEvent::Push,
            Subject::PullRequest { .. } => HookEvent::PullRequest,
            Subject::Issue { .. } => HookEvent::Issue,
            Subject::Comment { .. } => HookEvent::Comment,
            Subject::Pipeline { .. } => HookEvent::Pipeline,
        }
    }

    #[must_use]
    pub fn action(&self) -> Option<HookAction> {
        match self {
            Subject::Ping { .. } | Subject::Push { .. } => None,
            Subject::PullRequest { action, .. }
            | Subject::Issue { action, .. }
            | Subject::Comment { action, .. }
            | Subject::Pipeline { action, .. } => Some(*action),
        }
    }
}

#[must_use]
pub fn retry_after(attempt: u32) -> Option<Duration> {
    match attempt {
        1 => Some(Duration::from_secs(10)),
        2 => Some(Duration::from_mins(1)),
        3 => Some(Duration::from_mins(5)),
        4 => Some(Duration::from_mins(30)),
        5 => Some(Duration::from_hours(2)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn retries_back_off_then_stop_after_the_sixth_attempt() {
        let waits: Vec<Option<u64>> = (0..=7)
            .map(|attempt| retry_after(attempt).map(|wait| wait.as_secs()))
            .collect();
        assert_eq!(
            waits,
            [
                None,
                Some(10),
                Some(60),
                Some(300),
                Some(1800),
                Some(7200),
                None,
                None
            ]
        );
        assert_eq!(retry_after(MAX_ATTEMPTS), None);
    }

    fn repository() -> Repository {
        Repository {
            id: 1,
            owner: "acme".into(),
            name: "app".into(),
            full_name: "acme/app".into(),
            visibility: Visibility::Private,
        }
    }

    #[test]
    fn payloads_carry_the_repository_the_sender_and_the_subject_flat() {
        let payload = Payload {
            repository: repository(),
            sender: Some(Sender::DeployKey {
                deploy_key: "ci".into(),
            }),
            subject: Subject::Push {
                r#ref: "refs/heads/main".into(),
                before: None,
                after: Some("a".repeat(40)),
                head_commit: Some(CommitRef {
                    id: "a".repeat(40),
                    message: "m".into(),
                    author: CommitPerson {
                        name: "Alice".into(),
                        email: "alice@example.com".into(),
                    },
                    timestamp: OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap(),
                }),
            },
        };
        assert_eq!(payload.subject.event(), HookEvent::Push);
        assert_eq!(payload.subject.action(), None);
        assert_eq!(
            serde_json::to_value(&payload).unwrap(),
            json!({
                "repository": {
                    "id": 1, "owner": "acme", "name": "app", "full_name": "acme/app",
                    "visibility": "private",
                },
                "sender": { "deploy_key": "ci" },
                "ref": "refs/heads/main",
                "before": null,
                "after": "a".repeat(40),
                "head_commit": {
                    "id": "a".repeat(40),
                    "message": "m",
                    "author": { "name": "Alice", "email": "alice@example.com" },
                    "timestamp": "2023-11-14T22:13:20Z",
                },
            })
        );
        assert_eq!(
            serde_json::from_value::<Payload>(serde_json::to_value(&payload).unwrap()).unwrap(),
            payload
        );
        let issue = Payload {
            repository: repository(),
            sender: Some(Sender::User {
                username: "alice".into(),
            }),
            subject: Subject::Issue {
                action: HookAction::Closed,
                issue: IssueRef {
                    number: 3,
                    title: "t".into(),
                    body: String::new(),
                    state: IssueState::Closed,
                    author: None,
                },
            },
        };
        let value = serde_json::to_value(&issue).unwrap();
        assert_eq!(value["sender"], json!({ "username": "alice" }));
        assert_eq!(value["action"], "closed");
        assert_eq!(value["issue"]["state"], "closed");
        assert_eq!(
            serde_json::from_value::<Payload>(value).unwrap(),
            issue,
            "a stored payload reads back unchanged"
        );
    }

    #[test]
    fn text_cut_to_max_text_keeps_a_fully_escaped_payload_under_max_payload() {
        let escaped = |chars: usize| "\u{1}".repeat(chars);
        let max_text = usize::try_from(MAX_TEXT).unwrap();
        let payload = Payload {
            repository: Repository {
                id: i64::MAX,
                owner: "o".repeat(63),
                name: "n".repeat(63),
                full_name: format!("{}/{}", "o".repeat(63), "n".repeat(63)),
                visibility: Visibility::Private,
            },
            sender: Some(Sender::User {
                username: "u".repeat(63),
            }),
            subject: Subject::PullRequest {
                action: HookAction::Synchronized,
                pull_request: PullRef {
                    number: i64::MAX,
                    title: escaped(255),
                    body: escaped(max_text),
                    state: PullState::Open,
                    source_branch: escaped(255),
                    target_branch: escaped(255),
                    head_sha: "a".repeat(64),
                    merge_sha: Some("a".repeat(64)),
                    author: Some("u".repeat(63)),
                },
            },
        };
        let bytes = serde_json::to_vec(&payload).unwrap().len();
        assert!(
            bytes >= max_text * 6,
            "each control character escapes to six bytes"
        );
        assert!(
            bytes <= usize::try_from(MAX_PAYLOAD).unwrap(),
            "{bytes} bytes"
        );
    }

    #[test]
    fn database_text_matches_json() {
        for event in [
            HookEvent::Ping,
            HookEvent::Push,
            HookEvent::PullRequest,
            HookEvent::Issue,
            HookEvent::Comment,
            HookEvent::Pipeline,
        ] {
            assert_eq!(serde_json::to_value(event).unwrap(), event.as_str());
            assert_eq!(event.as_str().parse(), Ok(event));
        }
        assert_eq!(
            serde_json::to_value(HookAction::Synchronized).unwrap(),
            "synchronized"
        );
        assert!("pr_comment".parse::<HookEvent>().is_err());
    }
}
