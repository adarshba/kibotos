use std::collections::{BTreeMap, HashSet};

use kibotos_core::{Matcher, Restriction, Role, Side, Strategy};
use kibotos_git::Sha;
use serde::Serialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::bitbucket::{
    Action, Activity, Anchor, Comment, FileType, RefMatcher, RefRestriction, Severity, State, User,
};

pub const MAX_TITLE: usize = 255;
pub const MAX_NAME: usize = 255;
pub const MAX_REASON: usize = 2_000;
const DELETED_USER: &str = "a deleted user";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum Attribution {
    User(i64),
    External(String),
}

impl Attribution {
    #[must_use]
    pub fn user(&self) -> Option<i64> {
        match self {
            Attribution::User(id) => Some(*id),
            Attribution::External(_) => None,
        }
    }

    #[must_use]
    pub fn external(&self) -> Option<&str> {
        match self {
            Attribution::User(_) => None,
            Attribution::External(name) => Some(name),
        }
    }
}

#[must_use]
pub fn attribute(user: &User, matched: Option<i64>) -> Attribution {
    if let Some(id) = matched {
        return Attribution::User(id);
    }
    let name = [&user.display_name, &user.name]
        .into_iter()
        .flatten()
        .map(|name| name.trim())
        .find(|name| !name.is_empty())
        .unwrap_or(DELETED_USER);
    Attribution::External(cut(name, MAX_NAME))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip(pub String);

#[must_use]
pub fn role(permission: &str) -> Option<Role> {
    let level = permission
        .strip_prefix("PROJECT_")
        .or_else(|| permission.strip_prefix("REPO_"))?;
    match level {
        "READ" => Some(Role::Reporter),
        "WRITE" => Some(Role::Developer),
        "ADMIN" => Some(Role::Maintainer),
        _ => None,
    }
}

pub fn matcher(found: &RefMatcher) -> Result<Matcher, Skip> {
    let shown = found.display_id.as_deref().unwrap_or(&found.id);
    let (kind, value) = match found.kind.id.as_str() {
        "ANY_REF" => ("any", ""),
        "BRANCH" => match found.id.strip_prefix("refs/heads/") {
            Some(branch) => ("branch", branch),
            None if found.id.starts_with("refs/") => {
                return Err(Skip(format!(
                    "{shown}: only branch rules are imported, not tag rules"
                )));
            }
            None => ("branch", found.id.as_str()),
        },
        "PATTERN" => ("pattern", found.id.as_str()),
        other => {
            return Err(Skip(format!(
                "{shown}: {} matchers are not imported",
                other.to_ascii_lowercase()
            )));
        }
    };
    Matcher::parse(kind, value).map_err(|err| Skip(format!("{shown}: {err}")))
}

pub fn restriction(found: &RefRestriction) -> Result<(Matcher, Restriction), Skip> {
    let kind = match found.kind.as_str() {
        "read-only" => Restriction::ReadOnly,
        "no-deletes" => Restriction::NoDeletes,
        "fast-forward-only" => Restriction::FastForwardOnly,
        "pull-request-only" => Restriction::PullRequestOnly,
        other => return Err(Skip(format!("restriction type {other} is not imported"))),
    };
    Ok((matcher(&found.matcher)?, kind))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub id: i64,
    pub author: User,
    pub text: String,
    pub created: i64,
    pub updated: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNote {
    pub key: String,
    pub author: User,
    pub text: String,
    pub created: i64,
    pub resolved: Option<i64>,
    pub resolver: Option<User>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub root: Note,
    pub anchor: Option<Anchor>,
    pub replies: Vec<Note>,
    pub tasks: Vec<TaskNote>,
}

fn note(comment: &Comment) -> Note {
    Note {
        id: comment.id,
        author: comment.author.clone(),
        text: comment.text.clone(),
        created: comment.created_date,
        updated: comment.updated_date,
    }
}

fn blocker(comment: &Comment) -> TaskNote {
    let resolved = comment.state == State::Resolved;
    TaskNote {
        key: comment.id.to_string(),
        author: comment.author.clone(),
        text: comment.text.clone(),
        created: comment.created_date,
        resolved: resolved.then(|| comment.resolved_date.unwrap_or(comment.updated_date)),
        resolver: comment.resolver.clone().filter(|_| resolved),
    }
}

fn legacy_tasks(comment: &Comment, tasks: &mut Vec<TaskNote>) {
    tasks.extend(comment.tasks.iter().map(|task| {
        let resolved = task.state == State::Resolved;
        TaskNote {
            key: format!("t{}", task.id),
            author: task.author.clone(),
            text: task.text.clone(),
            created: task.created_date,
            resolved: resolved.then_some(task.created_date),
            resolver: None,
        }
    }));
}

#[must_use]
pub fn thread(root: &Comment, legacy: bool) -> Thread {
    let mut descendants = Vec::new();
    let mut stack: Vec<&Comment> = root.comments.iter().collect();
    while let Some(comment) = stack.pop() {
        descendants.push(comment);
        stack.extend(comment.comments.iter());
    }
    descendants.sort_by_key(|comment| (comment.created_date, comment.id));
    let mut tasks = Vec::new();
    if root.severity == Severity::Blocker {
        tasks.push(blocker(root));
    }
    if legacy {
        legacy_tasks(root, &mut tasks);
    }
    let mut replies = Vec::new();
    for comment in descendants {
        if comment.severity == Severity::Blocker {
            tasks.push(blocker(comment));
        } else {
            replies.push(note(comment));
        }
        if legacy {
            legacy_tasks(comment, &mut tasks);
        }
    }
    tasks.sort_by(|a, b| (a.created, &a.key).cmp(&(b.created, &b.key)));
    Thread {
        root: note(root),
        anchor: root.anchor.clone(),
        replies,
        tasks,
    }
}

#[must_use]
pub fn roots(activities: &[Activity]) -> Vec<Comment> {
    let deleted: HashSet<i64> = activities
        .iter()
        .filter(|activity| activity.comment_action.as_deref() == Some("DELETED"))
        .filter_map(|activity| activity.comment.as_ref().map(|comment| comment.id))
        .collect();
    let mut found: BTreeMap<i64, Comment> = BTreeMap::new();
    for activity in activities {
        let Some(comment) = activity
            .comment
            .as_ref()
            .filter(|_| activity.action == Action::Commented)
        else {
            continue;
        };
        if deleted.contains(&comment.id) {
            continue;
        }
        let mut comment = comment.clone();
        if comment.anchor.is_none() {
            comment.anchor.clone_from(&activity.comment_anchor);
        }
        let newer = found
            .get(&comment.id)
            .is_none_or(|kept| comment.updated_date > kept.updated_date);
        if newer {
            found.insert(comment.id, comment);
        }
    }
    let mut nested = HashSet::new();
    for comment in found.values() {
        let mut stack: Vec<&Comment> = comment.comments.iter().collect();
        while let Some(child) = stack.pop() {
            nested.insert(child.id);
            stack.extend(child.comments.iter());
        }
    }
    let mut roots: Vec<Comment> = found
        .into_values()
        .filter(|comment| !nested.contains(&comment.id))
        .map(|mut comment| {
            prune(&mut comment, &deleted);
            comment
        })
        .collect();
    roots.sort_by_key(|comment| (comment.created_date, comment.id));
    roots
}

fn prune(comment: &mut Comment, deleted: &HashSet<i64>) {
    comment
        .comments
        .retain(|child| !deleted.contains(&child.id));
    for child in &mut comment.comments {
        prune(child, deleted);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewAnchor {
    pub path: String,
    pub side: Side,
    pub line: u32,
    pub commit: String,
}

#[must_use]
pub fn anchor(found: &Anchor) -> Option<NewAnchor> {
    let line = found.line.filter(|line| *line > 0)?;
    let (side, commit, path) = match found.file_type {
        Some(FileType::From) => (
            Side::Old,
            found.from_hash.as_deref()?,
            found.src_path.as_deref().unwrap_or(&found.path),
        ),
        Some(FileType::To) | None => (Side::New, found.to_hash.as_deref()?, found.path.as_str()),
    };
    let commit = Sha::parse(commit).filter(|sha| matches!(sha.as_str().len(), 40 | 64))?;
    Some(NewAnchor {
        path: path.to_owned(),
        side,
        line,
        commit: commit.as_str().to_owned(),
    })
}

#[must_use]
pub fn unplaced(found: &Anchor, text: &str) -> String {
    match found.line {
        Some(line) => format!("`{}:{line}`\n\n{text}", found.path),
        None => format!("`{}`\n\n{text}", found.path),
    }
}

#[must_use]
pub fn strategy(parents: &[Sha], merge: &Sha, head: &Sha) -> Strategy {
    if merge == head {
        Strategy::FastForward
    } else if parents.len() > 1 {
        Strategy::Merge
    } else {
        Strategy::Squash
    }
}

#[must_use]
pub fn fingerprint(value: &serde_json::Value) -> [u8; 32] {
    Sha256::digest(value.to_string().as_bytes()).into()
}

#[must_use]
pub fn redact(text: &str, token: &str) -> String {
    let hidden = if token.is_empty() {
        text.to_owned()
    } else {
        text.replace(token, "***")
    };
    cut(&hidden, MAX_REASON)
}

#[must_use]
pub fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[must_use]
pub fn time(millis: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

#[must_use]
pub fn version(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |minor| {
        minor
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .ok()
    })?;
    Some((major, minor))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::bitbucket::LineType;

    fn user(value: serde_json::Value) -> User {
        serde_json::from_value(value).unwrap()
    }

    fn comment(value: serde_json::Value) -> Comment {
        serde_json::from_value(value).unwrap()
    }

    fn sha(c: char) -> Sha {
        Sha::parse(&c.to_string().repeat(40)).unwrap()
    }

    #[test]
    fn roles_follow_the_permission_level() {
        for (permission, want) in [
            ("PROJECT_READ", Some(Role::Reporter)),
            ("PROJECT_WRITE", Some(Role::Developer)),
            ("PROJECT_ADMIN", Some(Role::Maintainer)),
            ("REPO_READ", Some(Role::Reporter)),
            ("REPO_WRITE", Some(Role::Developer)),
            ("REPO_ADMIN", Some(Role::Maintainer)),
            ("PROJECT_CREATE", None),
            ("SYS_ADMIN", None),
            ("READ", None),
        ] {
            assert_eq!(role(permission), want, "{permission}");
        }
    }

    fn rule(kind: &str, matcher: &serde_json::Value) -> RefRestriction {
        serde_json::from_value(json!({ "id": 1, "type": kind, "matcher": matcher })).unwrap()
    }

    #[test]
    fn restrictions_map_by_type_and_matcher() {
        let branch =
            json!({ "id": "refs/heads/main", "displayId": "main", "type": { "id": "BRANCH" } });
        let pattern =
            json!({ "id": "release/*", "displayId": "release/*", "type": { "id": "PATTERN" } });
        let any = json!({ "id": "ANY_REF_MATCHER_ID", "type": { "id": "ANY_REF" } });
        for (kind, matcher, want) in [
            (
                "read-only",
                branch.clone(),
                (Matcher::Branch("main".into()), Restriction::ReadOnly),
            ),
            (
                "no-deletes",
                pattern,
                (Matcher::Pattern("release/*".into()), Restriction::NoDeletes),
            ),
            (
                "fast-forward-only",
                any.clone(),
                (Matcher::Any, Restriction::FastForwardOnly),
            ),
            (
                "pull-request-only",
                branch.clone(),
                (Matcher::Branch("main".into()), Restriction::PullRequestOnly),
            ),
        ] {
            assert_eq!(restriction(&rule(kind, &matcher)), Ok(want), "{kind}");
        }
        for (kind, matcher, says) in [
            (
                "read-only",
                json!({ "id": "production", "type": { "id": "MODEL_BRANCH" } }),
                "model_branch matchers",
            ),
            (
                "read-only",
                json!({ "id": "feature", "type": { "id": "MODEL_CATEGORY" } }),
                "model_category matchers",
            ),
            (
                "read-only",
                json!({ "id": "refs/tags/v1", "displayId": "v1", "type": { "id": "BRANCH" } }),
                "tag rules",
            ),
            ("no-rewrites", any, "no-rewrites is not imported"),
            (
                "read-only",
                json!({ "id": "a b", "type": { "id": "PATTERN" } }),
                "whitespace",
            ),
        ] {
            let Err(Skip(reason)) = restriction(&rule(kind, &matcher)) else {
                panic!("{kind} should be skipped");
            };
            assert!(reason.contains(says), "{reason}");
        }
    }

    #[test]
    fn a_thread_flattens_replies_and_turns_blockers_into_tasks() {
        let root = comment(json!({
            "id": 1, "text": "root", "createdDate": 10, "updatedDate": 10, "severity": "BLOCKER",
            "state": "RESOLVED", "resolvedDate": 50, "resolver": { "name": "bob" },
            "comments": [
                { "id": 3, "text": "late", "createdDate": 30, "updatedDate": 30 },
                { "id": 2, "text": "early", "createdDate": 20, "updatedDate": 20, "comments": [
                    { "id": 4, "text": "deep", "createdDate": 25, "updatedDate": 26 },
                    { "id": 5, "text": "fix it", "createdDate": 40, "updatedDate": 40, "severity": "BLOCKER",
                      "comments": [{ "id": 6, "text": "deeper", "createdDate": 45, "updatedDate": 45 }] }
                ] }
            ]
        }));
        let thread = thread(&root, false);
        assert_eq!(thread.root.text, "root");
        let replies: Vec<(i64, &str)> = thread
            .replies
            .iter()
            .map(|reply| (reply.id, reply.text.as_str()))
            .collect();
        assert_eq!(
            replies,
            [(2, "early"), (4, "deep"), (3, "late"), (6, "deeper")]
        );
        let tasks: Vec<(&str, &str, Option<i64>)> = thread
            .tasks
            .iter()
            .map(|task| (task.key.as_str(), task.text.as_str(), task.resolved))
            .collect();
        assert_eq!(tasks, [("1", "root", Some(50)), ("5", "fix it", None)]);
        assert_eq!(
            thread.tasks[0].resolver,
            Some(user(json!({ "name": "bob" })))
        );
    }

    #[test]
    fn legacy_tasks_are_read_only_when_asked() {
        let root = comment(json!({
            "id": 1, "text": "root", "createdDate": 10, "updatedDate": 10,
            "tasks": [{ "id": 7, "text": "old task", "state": "RESOLVED", "createdDate": 12 }],
            "comments": [{ "id": 2, "text": "r", "createdDate": 20, "updatedDate": 20,
                           "tasks": [{ "id": 8, "text": "open", "createdDate": 21 }] }]
        }));
        assert_eq!(thread(&root, false).tasks.len(), 0);
        let tasks: Vec<(String, Option<i64>)> = thread(&root, true)
            .tasks
            .into_iter()
            .map(|task| (task.key, task.resolved))
            .collect();
        assert_eq!(
            tasks,
            [("t7".to_owned(), Some(12)), ("t8".to_owned(), None)]
        );
    }

    #[test]
    fn roots_keep_the_newest_copy_and_drop_nested_and_deleted_comments() {
        let activities: Vec<Activity> = serde_json::from_value(json!([
            { "id": 1, "createdDate": 1, "action": "COMMENTED", "commentAction": "ADDED",
              "comment": { "id": 10, "text": "v1", "createdDate": 1, "updatedDate": 1 } },
            { "id": 2, "createdDate": 2, "action": "COMMENTED", "commentAction": "EDITED",
              "comment": { "id": 10, "text": "v2", "createdDate": 1, "updatedDate": 5,
                           "comments": [{ "id": 11, "text": "reply", "createdDate": 3, "updatedDate": 3 },
                                        { "id": 13, "text": "gone", "createdDate": 3, "updatedDate": 3 }] } },
            { "id": 3, "createdDate": 3, "action": "COMMENTED", "commentAction": "REPLIED",
              "comment": { "id": 11, "text": "reply", "createdDate": 3, "updatedDate": 3 } },
            { "id": 4, "createdDate": 4, "action": "COMMENTED", "commentAction": "ADDED",
              "commentAnchor": { "path": "a.rs", "line": 3, "lineType": "ADDED", "fileType": "TO",
                                 "toHash": "1111111111111111111111111111111111111111" },
              "comment": { "id": 12, "text": "inline", "createdDate": 4, "updatedDate": 4 } },
            { "id": 5, "createdDate": 6, "action": "COMMENTED", "commentAction": "DELETED",
              "comment": { "id": 13, "text": "gone", "createdDate": 3, "updatedDate": 3 } },
            { "id": 6, "createdDate": 7, "action": "APPROVED" }
        ]))
        .unwrap();
        let roots = roots(&activities);
        let found: Vec<(i64, &str, usize)> = roots
            .iter()
            .map(|root| (root.id, root.text.as_str(), root.comments.len()))
            .collect();
        assert_eq!(found, [(10, "v2", 1), (12, "inline", 0)]);
        assert_eq!(roots[1].anchor.as_ref().unwrap().path, "a.rs");
    }

    fn found_anchor(file: Option<FileType>, line: Option<u32>) -> Anchor {
        Anchor {
            path: "src/new.rs".into(),
            src_path: Some("src/old.rs".into()),
            line,
            line_type: Some(LineType::Removed),
            file_type: file,
            from_hash: Some("a".repeat(40)),
            to_hash: Some("b".repeat(40)),
        }
    }

    #[test]
    fn anchors_land_on_the_side_their_file_type_names() {
        assert_eq!(
            anchor(&found_anchor(Some(FileType::From), Some(4))),
            Some(NewAnchor {
                path: "src/old.rs".into(),
                side: Side::Old,
                line: 4,
                commit: "a".repeat(40)
            })
        );
        for file in [Some(FileType::To), None] {
            assert_eq!(
                anchor(&found_anchor(file, Some(4))),
                Some(NewAnchor {
                    path: "src/new.rs".into(),
                    side: Side::New,
                    line: 4,
                    commit: "b".repeat(40)
                })
            );
        }
        assert_eq!(anchor(&found_anchor(Some(FileType::To), None)), None);
        assert_eq!(anchor(&found_anchor(Some(FileType::To), Some(0))), None);
        let mut short = found_anchor(Some(FileType::To), Some(1));
        short.to_hash = Some("abc123".into());
        assert_eq!(anchor(&short), None);
        assert_eq!(
            unplaced(&found_anchor(Some(FileType::To), Some(4)), "hm"),
            "`src/new.rs:4`\n\nhm"
        );
        assert_eq!(
            unplaced(&found_anchor(None, None), "hm"),
            "`src/new.rs`\n\nhm"
        );
    }

    #[test]
    fn strategy_follows_the_merge_commit_shape() {
        let (head, merge, base) = (sha('a'), sha('b'), sha('c'));
        assert_eq!(
            strategy(std::slice::from_ref(&base), &head, &head),
            Strategy::FastForward
        );
        assert_eq!(
            strategy(&[base.clone(), head.clone()], &merge, &head),
            Strategy::Merge
        );
        assert_eq!(strategy(&[base], &merge, &head), Strategy::Squash);
        assert_eq!(strategy(&[], &merge, &head), Strategy::Squash);
    }

    #[test]
    fn attribution_prefers_a_match_then_display_name_then_name() {
        let jane = user(json!({ "name": "jane", "displayName": "Jane Citizen" }));
        assert_eq!(attribute(&jane, Some(7)), Attribution::User(7));
        assert_eq!(
            attribute(&jane, None),
            Attribution::External("Jane Citizen".into())
        );
        assert_eq!(
            attribute(&user(json!({ "name": "svc", "displayName": " " })), None),
            Attribution::External("svc".into())
        );
        assert_eq!(
            attribute(&User::default(), None),
            Attribution::External("a deleted user".into())
        );
        let long = user(json!({ "displayName": "x".repeat(300) }));
        assert_eq!(
            attribute(&long, None).external().map(str::len),
            Some(MAX_NAME)
        );
    }

    #[test]
    fn redact_hides_the_token_and_bounds_the_length() {
        assert_eq!(
            redact("fatal: Bearer s3cret failed for s3cret", "s3cret"),
            "fatal: Bearer *** failed for ***"
        );
        assert_eq!(redact("plain", ""), "plain");
        assert_eq!(redact(&"é".repeat(3_000), "x").chars().count(), MAX_REASON);
    }

    #[test]
    fn versions_parse_major_and_minor() {
        assert_eq!(version("8.19.1"), Some((8, 19)));
        assert_eq!(version("7.1"), Some((7, 1)));
        assert_eq!(version("7"), Some((7, 0)));
        assert_eq!(version("10.0.0-rc1"), Some((10, 0)));
        assert_eq!(version("7.21-SNAPSHOT"), Some((7, 21)));
        assert_eq!(version("next"), None);
    }

    #[test]
    fn fingerprints_change_with_the_value() {
        let one = fingerprint(&json!({ "a": 1 }));
        assert_eq!(one, fingerprint(&json!({ "a": 1 })));
        assert_ne!(one, fingerprint(&json!({ "a": 2 })));
        assert_eq!(time(1_700_000_000_123).unix_timestamp(), 1_700_000_000);
    }
}
