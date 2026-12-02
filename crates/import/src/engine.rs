use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use kibotos_core::import::{ImportStatus, ItemKind, ItemStatus, LinkKind};
use kibotos_core::{
    Event, Matcher, PullState, Restriction, ReviewState, Role, Strategy, TaskState, Visibility,
    validate_owner, validate_repo,
};
use kibotos_db::imports::{
    self, ImportedComment, ImportedEvent, ImportedPull, ImportedReview, ImportedTask, ItemCounts,
    ItemTarget, NewLink, Owner, Record,
};
use kibotos_db::pulls::Snapshot;
use kibotos_db::repos::{self, NewRepo, Reader, RepoPatch};
use kibotos_db::reviews::Anchor as DbAnchor;
use kibotos_db::{branch_permissions, default_reviewers, orgs, pulls};
use kibotos_git::{Limits, Pin, Refs, Sha, Store};
use reqwest::Url;
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use thiserror::Error;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Host;

use crate::bitbucket::{
    Action, Activity, Branch, Client, Error, Page, PermittedGroup, PermittedUser, Project,
    Properties, PullRequest, PullRequestCondition, PullRequestSettings, PullStatus, RefRestriction,
    Repository, ReviewStatus, User,
};
use crate::map::{
    self, Attribution, MAX_TITLE, NewAnchor, Skip, anchor, attribute, fingerprint, redact, roots,
    strategy, thread, time, unplaced,
};

pub const API: &str = "/rest/api/1.0";
const BRANCH_PERMISSIONS: &str = "/rest/branch-permissions/2.0";
const DEFAULT_REVIEWERS: &str = "/rest/default-reviewers/1.0";
const BEAT: Duration = Duration::from_secs(5);
const MAX_URL: usize = 2048;
const MAX_PROJECT: usize = 128;
const MAX_SLUG: usize = 128;
const MAX_MERGE_APPROVALS: u32 = 5;
const MAX_CONDITION_APPROVALS: u32 = 20;
const NO_TEXT: &str = "(no text)";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct Invalid {
    pub field: &'static str,
    pub message: String,
}

impl Invalid {
    pub fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub base: Url,
    pub project: String,
    pub repo: Option<String>,
}

impl Request {
    pub fn parse(url: &str, project: &str, repo: Option<&str>) -> Result<Self, Invalid> {
        let invalid = |message: &str| Invalid::new("url", message);
        let url = url.trim();
        if url.chars().count() > MAX_URL {
            return Err(invalid("url must be at most 2048 characters"));
        }
        let base = Url::parse(url).map_err(|_| invalid("url is not a valid URL"))?;
        let loopback = match base.host() {
            Some(Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
            Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
            Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
            None => return Err(invalid("url must name a host")),
        };
        match base.scheme() {
            "https" => {}
            "http" if loopback => {}
            "http" => {
                return Err(invalid(
                    "url must use https:// unless it points at this machine",
                ));
            }
            _ => return Err(invalid("url must start with https://")),
        }
        if !base.username().is_empty() || base.password().is_some() {
            return Err(invalid("url must not hold a user name or password"));
        }
        if base.query().is_some() || base.fragment().is_some() {
            return Err(invalid("url must not have a query or fragment"));
        }
        let project = project.trim();
        if project.starts_with('~') {
            return Err(Invalid::new(
                "project",
                "personal projects (~user) are not imported; move the repositories to a project first",
            ));
        }
        let valid = project.len() <= MAX_PROJECT
            && project
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic())
            && project
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(Invalid::new(
                "project",
                "project must be a Bitbucket project key: a letter, then letters, digits or '_'",
            ));
        }
        let repo = repo.map(str::trim).filter(|repo| !repo.is_empty());
        if let Some(slug) = repo {
            let valid = slug.chars().count() <= MAX_SLUG
                && !slug
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || c == '/');
            if !valid {
                return Err(Invalid::new(
                    "repo",
                    "repo must be a repository slug of at most 128 characters",
                ));
            }
        }
        Ok(Self {
            base,
            project: project.to_owned(),
            repo: repo.map(str::to_owned),
        })
    }

    #[must_use]
    pub fn base_url(&self) -> String {
        self.base.as_str().trim_end_matches('/').to_owned()
    }
}

#[derive(Debug, Error)]
pub enum Refusal {
    #[error("Bitbucket rejected this token (401)")]
    Token,
    #[error("Bitbucket {0} is not supported; kibotos imports from Bitbucket 7.0 or later")]
    Version(String),
    #[error("the token can't read project {0}")]
    ProjectForbidden(String),
    #[error("no project {0} on this Bitbucket")]
    ProjectMissing(String),
    #[error("no repository {0} in project {1}")]
    RepoMissing(String, String),
    #[error("Bitbucket's clone links use {0}; run the import with that URL")]
    Origin(String),
    #[error(transparent)]
    Unreachable(Error),
}

impl Refusal {
    #[must_use]
    pub fn field(&self) -> Option<&'static str> {
        match self {
            Refusal::Token => Some("token"),
            Refusal::Version(_) | Refusal::Origin(_) => Some("url"),
            Refusal::ProjectForbidden(_) | Refusal::ProjectMissing(_) => Some("project"),
            Refusal::RepoMissing(..) => Some("repo"),
            Refusal::Unreachable(_) => None,
        }
    }
}

pub async fn preflight(client: &Client, request: &Request) -> Result<Properties, Refusal> {
    let client = client.clone().attempts(1);
    let unreachable = |err: Error| match err {
        Error::Unauthorized => Refusal::Token,
        err => Refusal::Unreachable(err),
    };
    let properties: Properties = client
        .get(&format!("{API}/application-properties"), &[])
        .await
        .map_err(unreachable)?;
    if map::version(&properties.version).is_none_or(|version| version < (7, 0)) {
        return Err(Refusal::Version(properties.version));
    }
    let project = &request.project;
    let found: Result<Project, Error> = client.get(&project_path(project), &[]).await;
    match found {
        Err(Error::Forbidden(_)) => return Err(Refusal::ProjectForbidden(project.clone())),
        Err(Error::NotFound(_)) => return Err(Refusal::ProjectMissing(project.clone())),
        found => found.map_err(unreachable).map(drop)?,
    }
    let sample = if let Some(slug) = &request.repo {
        let found: Result<Repository, Error> = client.get(&repo_path(project, slug), &[]).await;
        match found {
            Err(Error::Forbidden(_) | Error::NotFound(_)) => {
                return Err(Refusal::RepoMissing(slug.clone(), project.clone()));
            }
            found => Some(found.map_err(unreachable)?),
        }
    } else {
        let page: Page<Repository> = client
            .get(
                &format!("{}/repos", project_path(project)),
                &[("limit", "1")],
            )
            .await
            .map_err(unreachable)?;
        page.values.into_iter().next()
    };
    if let Some(cloned) = sample.as_ref().and_then(http_clone)
        && cloned.origin() != client.base().origin()
    {
        return Err(Refusal::Origin(cloned.origin().ascii_serialization()));
    }
    Ok(properties)
}

fn project_path(key: &str) -> String {
    format!("{API}/projects/{key}")
}

fn repo_path(key: &str, slug: &str) -> String {
    format!("{API}/projects/{key}/repos/{slug}")
}

#[derive(Clone)]
pub struct Engine {
    pub db: PgPool,
    pub store: Store,
    pub slots: Arc<Semaphore>,
    pub limits: Limits,
}

impl Engine {
    pub async fn run(
        &self,
        client: Client,
        job: i64,
        owner: Option<i64>,
        request: Request,
        stop: CancellationToken,
    ) -> ImportStatus {
        let halt = stop.child_token();
        let canceled = CancellationToken::new();
        let beat = tokio::spawn({
            let (db, halt, canceled) = (self.db.clone(), halt.clone(), canceled.clone());
            async move {
                loop {
                    match imports::beat(&db, job).await {
                        Ok(true) => {}
                        Ok(false) => {
                            canceled.cancel();
                            halt.cancel();
                            return;
                        }
                        Err(err) => tracing::warn!(job, %err, "import heartbeat failed"),
                    }
                    tokio::select! {
                        () = halt.cancelled() => return,
                        () = tokio::time::sleep(BEAT) => {}
                    }
                }
            }
        });
        let token = client.token().expose().to_owned();
        let mut run = Run {
            engine: self,
            client,
            job,
            owner,
            base: request.base_url(),
            token: token.clone(),
            halt,
            legacy: false,
            users: HashMap::new(),
        };
        tracing::info!(job, project = %request.project, "import started");
        let result = run.import(&request).await;
        beat.abort();
        let (status, error) = match result {
            Err(err) => (ImportStatus::Failed, Some(redact(&err.to_string(), &token))),
            Ok(()) if canceled.is_cancelled() => (ImportStatus::Canceled, None),
            Ok(()) if stop.is_cancelled() => (ImportStatus::Interrupted, None),
            Ok(()) => (ImportStatus::Succeeded, None),
        };
        if let Err(err) = imports::finish(&self.db, job, status, error.as_deref()).await {
            tracing::error!(job, %err, "recording the import's end failed");
        }
        if let Some(error) = &error {
            tracing::warn!(job, status = status.as_str(), %error, "import ended");
        } else {
            tracing::info!(job, status = status.as_str(), "import ended");
        }
        status
    }
}

#[derive(Debug, Clone)]
struct Done {
    status: ItemStatus,
    notes: Vec<String>,
    counts: ItemCounts,
    target: Option<ItemTarget>,
}

impl Done {
    fn new(status: ItemStatus) -> Self {
        Self {
            status,
            notes: Vec::new(),
            counts: ItemCounts::default(),
            target: None,
        }
    }

    fn skipped(reason: impl Into<String>) -> Self {
        let mut done = Self::new(ItemStatus::Skipped);
        done.notes.push(reason.into());
        done
    }

    fn changed(changed: bool) -> Self {
        Self::new(if changed {
            ItemStatus::Updated
        } else {
            ItemStatus::Unchanged
        })
    }

    fn at(mut self, target: ItemTarget) -> Self {
        self.target = Some(target);
        self
    }

    fn with(mut self, notes: Vec<String>) -> Self {
        self.notes.extend(notes);
        self
    }
}

#[derive(Debug, Clone)]
struct Org {
    id: i64,
    name: String,
}

#[derive(Debug, Clone)]
struct Local {
    id: i64,
    owner: String,
    name: String,
    created: bool,
}

#[derive(Debug, Clone)]
struct Wanted {
    description: String,
    visibility: Visibility,
    print: [u8; 32],
}

#[derive(Debug, Default)]
struct Shared {
    restrictions: Option<Vec<RefRestriction>>,
    conditions: Option<Vec<PullRequestCondition>>,
}

struct Run<'a> {
    engine: &'a Engine,
    client: Client,
    job: i64,
    owner: Option<i64>,
    base: String,
    token: String,
    halt: CancellationToken,
    legacy: bool,
    users: HashMap<String, Option<Reader>>,
}

#[derive(Debug, Clone, Serialize)]
struct PlannedComment {
    id: i64,
    author: Attribution,
    body: String,
    anchor: Option<NewAnchor>,
    created: i64,
    updated: i64,
}

#[derive(Debug, Clone, Serialize)]
struct PlannedTask {
    key: String,
    author: Attribution,
    body: String,
    created: i64,
    resolved: Option<i64>,
    resolver: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
struct PlannedThread {
    root: PlannedComment,
    replies: Vec<PlannedComment>,
    tasks: Vec<PlannedTask>,
}

#[derive(Debug, Clone, Serialize)]
struct PlannedEvent {
    id: i64,
    actor: Attribution,
    event: Event,
    created: i64,
}

#[derive(Debug, Clone, Serialize)]
struct PlannedReview {
    reviewer: i64,
    state: ReviewState,
    commit: Option<String>,
    updated: i64,
}

#[derive(Debug, Clone, Serialize)]
struct Plan {
    author: Attribution,
    title: String,
    body: String,
    source: String,
    target: String,
    head: String,
    state: PullState,
    draft: bool,
    merge: Option<(Strategy, String)>,
    merged_by: Option<i64>,
    created: i64,
    updated: i64,
    closed: Option<i64>,
    threads: Vec<PlannedThread>,
    events: Vec<PlannedEvent>,
    reviews: Vec<PlannedReview>,
    #[serde(skip)]
    notes: Vec<String>,
    #[serde(skip)]
    snapshot: Option<(Sha, Sha)>,
}

impl Plan {
    fn counts(&self) -> ItemCounts {
        let count = |n: usize| Some(i64::try_from(n).unwrap_or(i64::MAX));
        ItemCounts {
            comments: count(
                self.threads
                    .iter()
                    .map(|thread| 1 + thread.replies.len())
                    .sum(),
            ),
            tasks: count(self.threads.iter().map(|thread| thread.tasks.len()).sum()),
            reviews: count(self.reviews.len()),
            events: count(self.events.len()),
        }
    }
}

fn text(body: &str) -> String {
    if body.trim().is_empty() {
        NO_TEXT.to_owned()
    } else {
        body.to_owned()
    }
}

fn full_sha(text: &str) -> Option<Sha> {
    Sha::parse(text).filter(|sha| matches!(sha.as_str().len(), 40 | 64))
}

fn same_people(held: &[String], wanted: &[Reader]) -> bool {
    held.len() == wanted.len() && wanted.iter().all(|reader| held.contains(&reader.username))
}

fn repo_print(description: &str, visibility: Visibility) -> [u8; 32] {
    fingerprint(&serde_json::json!({
        "description": description,
        "visibility": visibility.as_str(),
    }))
}

fn refs_print(refs: &Refs) -> [u8; 32] {
    let branches = refs.branches.iter().map(|tip| ("heads", tip));
    let tags = refs.tags.iter().map(|tip| ("tags", tip));
    let tips: BTreeMap<String, &str> = branches
        .chain(tags)
        .map(|(kind, tip)| (format!("{kind}/{}", tip.name), tip.commit.as_str()))
        .collect();
    fingerprint(&serde_json::json!(tips))
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn link<'a>(base: &'a str, kind: LinkKind, external_id: &'a str) -> NewLink<'a> {
    NewLink {
        base_url: base,
        kind,
        external_id,
    }
}

fn http_clone(repo: &Repository) -> Option<Url> {
    let link = repo
        .links
        .clone
        .iter()
        .find(|link| link.name.as_deref() == Some("http"))?;
    Url::parse(&link.href).ok()
}

pub fn clone_url(base: &Url, repo: &Repository) -> Result<Url, Error> {
    let mut url = http_clone(repo)
        .ok_or_else(|| Error::Refused("Bitbucket listed no usable http clone link".into()))?;
    if url.origin() != base.origin() {
        return Err(Error::Refused(
            Refusal::Origin(url.origin().ascii_serialization()).to_string(),
        ));
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    Ok(url)
}

impl Run<'_> {
    fn db(&self) -> &PgPool {
        &self.engine.db
    }

    async fn settle(
        &self,
        kind: ItemKind,
        key: &str,
        result: Result<Done, Error>,
    ) -> Result<Option<Done>, Error> {
        let (done, fatal) = match result {
            Ok(done) => (done, None),
            Err(err) => {
                let reason = redact(&err.to_string(), &self.token);
                tracing::warn!(job = self.job, kind = kind.as_str(), key, %reason, "import item failed");
                let mut done = Done::new(ItemStatus::Failed);
                done.notes.push(reason);
                let fatal = matches!(err, Error::Unauthorized).then_some(err);
                (done, fatal)
            }
        };
        let reason = (!done.notes.is_empty()).then(|| redact(&done.notes.join("; "), &self.token));
        imports::record(
            self.db(),
            self.job,
            Record {
                kind,
                key,
                status: done.status,
                reason: reason.as_deref(),
                counts: done.counts,
                target: done.target.as_ref(),
            },
        )
        .await?;
        match fatal {
            Some(err) => Err(err),
            None => Ok((done.status != ItemStatus::Failed).then_some(done)),
        }
    }

    async fn import(&mut self, request: &Request) -> Result<(), Error> {
        let properties: Properties = self
            .client
            .get(&format!("{API}/application-properties"), &[])
            .await?;
        self.legacy = map::version(&properties.version).is_some_and(|version| version < (7, 2));
        let project: Project = self
            .client
            .get(&project_path(&request.project), &[])
            .await?;
        let key = project.key.clone();
        imports::pending(
            self.db(),
            self.job,
            ItemKind::Permissions,
            std::slice::from_ref(&key),
        )
        .await?;
        let org = match self.project(&project).await {
            Ok((done, org)) => {
                self.settle(ItemKind::Project, &key, Ok(done)).await?;
                org
            }
            Err(err) => {
                let message = err.to_string();
                self.settle(ItemKind::Project, &key, Err(err)).await?;
                self.settle(
                    ItemKind::Permissions,
                    &key,
                    Ok(Done::skipped("the project was not imported")),
                )
                .await?;
                return Err(Error::Refused(format!("project {key}: {message}")));
            }
        };
        let permissions = self.project_permissions(&key, &org).await;
        self.settle(ItemKind::Permissions, &key, permissions)
            .await?;
        let shared = self.shared(&key).await?;
        let repos: Vec<Repository> = match &request.repo {
            Some(slug) => vec![self.client.get(&repo_path(&key, slug), &[]).await?],
            None => {
                self.client
                    .all(&format!("{API}/projects/{key}/repos"), &[])
                    .await?
            }
        };
        let keys: Vec<String> = repos
            .iter()
            .map(|repo| format!("{key}/{}", repo.slug))
            .collect();
        for kind in [
            ItemKind::Repo,
            ItemKind::Git,
            ItemKind::MergeChecks,
            ItemKind::Permissions,
            ItemKind::BranchPermissions,
            ItemKind::DefaultReviewers,
        ] {
            imports::pending(self.db(), self.job, kind, &keys).await?;
        }
        for repo in &repos {
            if self.halt.is_cancelled() {
                break;
            }
            self.repo(&key, &project, &org, &shared, repo).await?;
        }
        Ok(())
    }

    async fn matched(&mut self, user: &User) -> Result<Option<Reader>, Error> {
        let Some(slug) = user
            .slug
            .as_deref()
            .or(user.name.as_deref())
            .map(str::trim)
            .filter(|slug| !slug.is_empty())
            .map(str::to_lowercase)
        else {
            return Ok(None);
        };
        if let Some(found) = self.users.get(&slug) {
            return Ok(found.clone());
        }
        let mut conn = self.db().acquire().await.map_err(kibotos_db::Error::from)?;
        let found = imports::match_user(&mut conn, &slug).await?;
        self.users.insert(slug, found.clone());
        Ok(found)
    }

    async fn who(&mut self, user: &User) -> Result<Attribution, Error> {
        let matched = self.matched(user).await?;
        Ok(attribute(user, matched.map(|reader| reader.id)))
    }

    async fn project(&mut self, project: &Project) -> Result<(Done, Org), Error> {
        let name = project.key.to_ascii_lowercase();
        validate_owner(&name).map_err(|err| {
            Error::Refused(format!("{name} can't be an organization name: {err}"))
        })?;
        let description = project.description.clone().unwrap_or_default();
        let print = fingerprint(&serde_json::json!({
            "name": name,
            "display_name": project.name,
            "description": description,
        }));
        let external = project.id.to_string();
        let mut tx = self.db().begin().await.map_err(kibotos_db::Error::from)?;
        let found = imports::link(&mut tx, link(&self.base, LinkKind::Project, &external)).await?;
        let linked = match found {
            Some(found) if imports::org_exists(&mut tx, found.local_id).await? => Some(found),
            _ => None,
        };
        let (id, done) = match linked {
            Some(found) if found.fingerprint == print => {
                (found.local_id, Done::new(ItemStatus::Unchanged))
            }
            Some(found) => {
                imports::update_org(&mut tx, found.local_id, &project.name, &description).await?;
                (found.local_id, Done::new(ItemStatus::Updated))
            }
            None => match imports::owner(&mut tx, &name).await? {
                Some(Owner::Org(id)) => {
                    let mut done = Done::new(ItemStatus::Imported);
                    done.notes
                        .push(format!("reused the existing organization {name}"));
                    (id, done)
                }
                Some(Owner::User) => {
                    return Err(Error::Refused(format!(
                        "a kibotos user is named {name}, so the project has no organization to go to"
                    )));
                }
                None => {
                    let id = imports::insert_org(
                        &mut tx,
                        &name,
                        &project.name,
                        &description,
                        self.owner,
                    )
                    .await?;
                    (id, Done::new(ItemStatus::Imported))
                }
            },
        };
        imports::set_link(
            &mut tx,
            link(&self.base, LinkKind::Project, &external),
            id,
            &print,
        )
        .await?;
        tx.commit().await.map_err(kibotos_db::Error::from)?;
        let done = done.at(ItemTarget::Org { org: name.clone() });
        Ok((done, Org { id, name }))
    }

    async fn optional<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<Option<Vec<T>>, Error> {
        match self.client.all(path, &[]).await {
            Ok(values) => Ok(Some(values)),
            Err(Error::Forbidden(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    async fn grants(
        &mut self,
        users: &[PermittedUser],
        groups: &[PermittedGroup],
    ) -> Result<(Vec<(Reader, Role)>, Vec<String>), Error> {
        let mut notes: Vec<String> = groups
            .iter()
            .map(|grant| {
                format!(
                    "group {} ({}) is not imported; kibotos has no groups",
                    grant.group.name, grant.permission
                )
            })
            .collect();
        let mut wanted = Vec::new();
        let mut unmatched = 0;
        for grant in users {
            let Some(role) = map::role(&grant.permission) else {
                continue;
            };
            match self.matched(&grant.user).await? {
                Some(reader) => wanted.push((reader, role)),
                None => unmatched += 1,
            }
        }
        if unmatched > 0 {
            notes.push(format!(
                "{} no kibotos account",
                plural(unmatched, "user with a grant has", "users with grants have")
            ));
        }
        Ok((wanted, notes))
    }

    async fn project_permissions(&mut self, key: &str, org: &Org) -> Result<Done, Error> {
        let Some(users) = self
            .optional::<PermittedUser>(&format!("{API}/projects/{key}/permissions/users"))
            .await?
        else {
            return Ok(Done::skipped(
                "the token lacks project admin, so permissions can't be read",
            ));
        };
        let groups = self
            .optional::<PermittedGroup>(&format!("{API}/projects/{key}/permissions/groups"))
            .await?
            .unwrap_or_default();
        let (wanted, notes) = self.grants(&users, &groups).await?;
        let current = orgs::members(self.db(), org.id).await?;
        let mut changed = false;
        for (reader, role) in wanted {
            let held = current
                .iter()
                .find(|member| member.username == reader.username)
                .map(|member| member.role);
            if held == Some(Role::Owner) || held == Some(role) {
                continue;
            }
            orgs::set_member(self.db(), org.id, reader.id, role).await?;
            changed = true;
        }
        Ok(Done::changed(changed).with(notes).at(ItemTarget::Org {
            org: org.name.clone(),
        }))
    }

    async fn shared(&self, key: &str) -> Result<Shared, Error> {
        let restrictions = self
            .optional(&format!("{BRANCH_PERMISSIONS}/projects/{key}/restrictions"))
            .await?;
        let conditions = match self
            .client
            .get(
                &format!("{DEFAULT_REVIEWERS}/projects/{key}/conditions"),
                &[],
            )
            .await
        {
            Ok(conditions) => Some(conditions),
            Err(Error::Forbidden(_) | Error::NotFound(_)) => None,
            Err(err) => return Err(err),
        };
        Ok(Shared {
            restrictions,
            conditions,
        })
    }

    async fn repo(
        &mut self,
        key: &str,
        project: &Project,
        org: &Org,
        shared: &Shared,
        repo: &Repository,
    ) -> Result<(), Error> {
        let item = format!("{key}/{}", repo.slug);
        let result = self.ensure_repo(project, org, repo).await;
        let local = match result {
            Ok((done, local)) => self
                .settle(ItemKind::Repo, &item, Ok(done))
                .await?
                .and(local),
            Err(err) => self
                .settle(ItemKind::Repo, &item, Err(err))
                .await?
                .and(None),
        };
        let Some(local) = local else {
            for kind in [
                ItemKind::Git,
                ItemKind::MergeChecks,
                ItemKind::Permissions,
                ItemKind::BranchPermissions,
                ItemKind::DefaultReviewers,
            ] {
                self.settle(
                    kind,
                    &item,
                    Ok(Done::skipped("the repository was not imported")),
                )
                .await?;
            }
            return Ok(());
        };
        let base = format!("{API}/projects/{key}/repos/{}", repo.slug);
        let git = self.git(&base, repo, &local).await;
        self.settle(ItemKind::Git, &item, git).await?;
        let checks = self.merge_checks(&base, &local).await;
        self.settle(ItemKind::MergeChecks, &item, checks).await?;
        let permissions = self.repo_permissions(&base, &local).await;
        self.settle(ItemKind::Permissions, &item, permissions)
            .await?;
        let rules = self.branch_permissions(key, repo, shared, &local).await;
        self.settle(ItemKind::BranchPermissions, &item, rules)
            .await?;
        let conditions = self.default_reviewers(key, repo, shared, &local).await;
        self.settle(ItemKind::DefaultReviewers, &item, conditions)
            .await?;
        if self.halt.is_cancelled() {
            return Ok(());
        }
        let listed: Result<Vec<PullRequest>, Error> = self
            .client
            .all(
                &format!("{base}/pull-requests"),
                &[("state", "ALL"), ("order", "OLDEST")],
            )
            .await;
        let mut listed = match listed {
            Ok(listed) => listed,
            Err(err) => {
                self.settle(ItemKind::Pull, &format!("{item}#*"), Err(err))
                    .await?;
                return Ok(());
            }
        };
        listed.sort_by_key(|pull| pull.id);
        let keys: Vec<String> = listed
            .iter()
            .map(|pull| format!("{item}#{}", pull.id))
            .collect();
        imports::pending(self.db(), self.job, ItemKind::Pull, &keys).await?;
        let mut pins = Vec::new();
        for (pull, pull_key) in listed.iter().zip(&keys) {
            if self.halt.is_cancelled() {
                break;
            }
            match self.pull(&base, &local, repo, pull).await {
                Ok((done, pin)) => {
                    pins.extend(pin);
                    self.settle(ItemKind::Pull, pull_key, Ok(done)).await?;
                }
                Err(err) => {
                    self.settle(ItemKind::Pull, pull_key, Err(err)).await?;
                }
            }
        }
        if let Err(err) = self
            .engine
            .store
            .pin_pulls(&local.owner, &local.name, &pins)
            .await
        {
            tracing::warn!(job = self.job, repo = local.id, %err, "pinning pull request heads failed");
            self.settle(ItemKind::Git, &item, Err(err.into())).await?;
        }
        Ok(())
    }

    async fn ensure_repo(
        &mut self,
        project: &Project,
        org: &Org,
        repo: &Repository,
    ) -> Result<(Done, Option<Local>), Error> {
        if let Err(err) = validate_repo(&repo.slug) {
            return Ok((Done::skipped(format!("slug {}: {err}", repo.slug)), None));
        }
        if let Some(state) = repo.state.as_deref().filter(|state| *state != "AVAILABLE") {
            return Ok((
                Done::skipped(format!(
                    "the repository is {} on Bitbucket",
                    state.to_lowercase()
                )),
                None,
            ));
        }
        let description = repo.description.clone().unwrap_or_default();
        let visibility = if repo.public || project.public {
            Visibility::Public
        } else {
            Visibility::Private
        };
        let print = repo_print(&description, visibility);
        let wanted = Wanted {
            description,
            visibility,
            print,
        };
        let external = repo.id.to_string();
        let mut notes = Vec::new();
        if repo.archived {
            notes.push("archived on Bitbucket".to_owned());
        }
        if let Some(linked) = self.linked_repo(&external, &wanted).await? {
            return Ok((linked.0.with(notes), Some(linked.1)));
        }
        if repos::find(self.db(), &org.name, &repo.slug, None)
            .await?
            .is_some()
        {
            return Ok((
                Done::skipped(format!(
                    "{}/{} exists in kibotos and was not imported",
                    org.name, repo.slug
                )),
                None,
            ));
        }
        let mut tx = self.db().begin().await.map_err(kibotos_db::Error::from)?;
        let created = repos::insert(
            &mut tx,
            NewRepo {
                owner_id: org.id,
                name: &repo.slug,
                description: &wanted.description,
                visibility: wanted.visibility,
            },
        )
        .await?;
        imports::set_link(
            &mut tx,
            link(&self.base, LinkKind::Repo, &external),
            created.id,
            &wanted.print,
        )
        .await?;
        self.engine
            .store
            .init_bare(&created.owner, &created.name, created.id)
            .await?;
        tx.commit().await.map_err(kibotos_db::Error::from)?;
        let done = Done::new(ItemStatus::Imported)
            .with(notes)
            .at(ItemTarget::Repo {
                owner: created.owner.clone(),
                repo: created.name.clone(),
            });
        Ok((
            done,
            Some(Local {
                id: created.id,
                owner: created.owner,
                name: created.name,
                created: true,
            }),
        ))
    }

    async fn linked_repo(
        &self,
        external: &str,
        wanted: &Wanted,
    ) -> Result<Option<(Done, Local)>, Error> {
        let mut conn = self.db().acquire().await.map_err(kibotos_db::Error::from)?;
        let Some(found) =
            imports::link(&mut conn, link(&self.base, LinkKind::Repo, external)).await?
        else {
            return Ok(None);
        };
        let Some(existing) = repos::by_id(self.db(), found.local_id).await? else {
            return Ok(None);
        };
        let held = repo_print(&existing.description, existing.visibility);
        let done = if found.fingerprint == wanted.print {
            Done::new(ItemStatus::Unchanged)
        } else if found.fingerprint != held && held != wanted.print {
            Done::skipped(
                "skipped: its description or visibility changed in kibotos since the last import",
            )
        } else {
            repos::update(
                self.db(),
                existing.id,
                RepoPatch {
                    description: Some(&wanted.description),
                    visibility: Some(wanted.visibility),
                    rules: None,
                },
            )
            .await?;
            imports::set_link(
                &mut conn,
                link(&self.base, LinkKind::Repo, external),
                existing.id,
                &wanted.print,
            )
            .await?;
            Done::new(ItemStatus::Updated)
        };
        let done = done.at(ItemTarget::Repo {
            owner: existing.owner.clone(),
            repo: existing.name.clone(),
        });
        let local = Local {
            id: existing.id,
            owner: existing.owner,
            name: existing.name,
            created: false,
        };
        Ok(Some((done, local)))
    }

    async fn git(&self, base: &str, repo: &Repository, local: &Local) -> Result<Done, Error> {
        let external = repo.id.to_string();
        let store = &self.engine.store;
        let mut conn = self.db().acquire().await.map_err(kibotos_db::Error::from)?;
        let mirrored = imports::link(&mut conn, link(&self.base, LinkKind::Git, &external))
            .await?
            .filter(|found| found.local_id == local.id);
        let held = refs_print(&store.refs(&local.owner, &local.name).await?);
        let moved = match mirrored {
            Some(found) => found.fingerprint != held,
            None => repos::by_id(self.db(), local.id)
                .await?
                .is_some_and(|row| row.pushed_at.is_some()),
        };
        if moved {
            return Ok(Done::skipped(
                "git was skipped: branches or tags changed in kibotos since the last import",
            ));
        }
        let url = clone_url(self.client.base(), repo)?;
        let default: Option<Branch> = match self
            .client
            .get(&format!("{base}/branches/default"), &[])
            .await
        {
            Ok(branch) => Some(branch),
            Err(Error::Unauthorized) => return Err(Error::Unauthorized),
            Err(_) => None,
        };
        {
            let _slot = self
                .engine
                .slots
                .acquire()
                .await
                .map_err(|err| Error::Refused(err.to_string()))?;
            store
                .mirror(
                    &local.owner,
                    &local.name,
                    url.as_str(),
                    &self.token,
                    &self.engine.limits,
                )
                .await
                .map_err(|err| self.git_failure(err))?;
        }
        let fetched = refs_print(&store.refs(&local.owner, &local.name).await?);
        if let Some(branch) = default
            && store
                .set_default_branch(&local.owner, &local.name, &branch.display_id)
                .await?
        {
            imports::set_default_branch(&mut conn, local.id, &branch.display_id).await?;
        }
        imports::set_link(
            &mut conn,
            link(&self.base, LinkKind::Git, &external),
            local.id,
            &fetched,
        )
        .await?;
        let status = if local.created {
            ItemStatus::Imported
        } else if fetched != held {
            ItemStatus::Updated
        } else {
            ItemStatus::Unchanged
        };
        Ok(Done::new(status).at(ItemTarget::Repo {
            owner: local.owner.clone(),
            repo: local.name.clone(),
        }))
    }

    fn git_failure(&self, err: kibotos_git::Error) -> Error {
        let limits = &self.engine.limits;
        let message = match err {
            kibotos_git::Error::TooLarge(_) => format!(
                "the repository is larger than --import-max-repo-bytes ({} bytes); pull requests are still imported",
                limits.max_repo_bytes
            ),
            kibotos_git::Error::TimedOut(_) => format!(
                "git fetch ran longer than --import-git-timeout ({} s); pull requests are still imported",
                limits.git_timeout.as_secs()
            ),
            err => return Error::Git(err),
        };
        Error::Refused(message)
    }

    async fn merge_checks(&self, base: &str, local: &Local) -> Result<Done, Error> {
        let settings: PullRequestSettings = match self
            .client
            .get(&format!("{base}/settings/pull-requests"), &[])
            .await
        {
            Ok(settings) => settings,
            Err(Error::Forbidden(_)) => {
                return Ok(Done::skipped(
                    "the token lacks repo admin, so merge checks can't be read",
                ));
            }
            Err(err) => return Err(err),
        };
        let mut notes = Vec::new();
        let wanted = settings.required_approvers.count();
        if wanted > MAX_MERGE_APPROVALS {
            notes.push(format!(
                "{wanted} required approvals capped at {MAX_MERGE_APPROVALS}"
            ));
        }
        let approvals = u8::try_from(wanted.min(MAX_MERGE_APPROVALS)).unwrap_or(5);
        if settings.required_successful_builds.count() > 0 {
            notes.push(
                "required successful builds are not imported; turn on passing CI in kibotos"
                    .to_owned(),
            );
        }
        if settings.required_all_approvers {
            notes.push("\"all reviewers approve\" is not imported".to_owned());
        }
        let mut conn = self.db().acquire().await.map_err(kibotos_db::Error::from)?;
        let changed = imports::set_merge_checks(
            &mut conn,
            local.id,
            approvals,
            settings.required_all_tasks_complete,
        )
        .await?;
        Ok(Done::changed(changed).with(notes).at(ItemTarget::Settings {
            owner: local.owner.clone(),
            repo: local.name.clone(),
        }))
    }

    async fn repo_permissions(&mut self, base: &str, local: &Local) -> Result<Done, Error> {
        let Some(users) = self
            .optional::<PermittedUser>(&format!("{base}/permissions/users"))
            .await?
        else {
            return Ok(Done::skipped(
                "the token lacks repo admin, so permissions can't be read",
            ));
        };
        let groups = self
            .optional::<PermittedGroup>(&format!("{base}/permissions/groups"))
            .await?
            .unwrap_or_default();
        let (wanted, notes) = self.grants(&users, &groups).await?;
        let current = repos::collaborators(self.db(), local.id).await?;
        let mut changed = false;
        for (reader, role) in wanted {
            let held = current
                .iter()
                .find(|member| member.username == reader.username)
                .map(|member| member.role);
            if held == Some(Role::Owner) || held == Some(role) {
                continue;
            }
            repos::set_collaborator(self.db(), local.id, reader.id, role).await?;
            changed = true;
        }
        Ok(Done::changed(changed).with(notes).at(ItemTarget::Settings {
            owner: local.owner.clone(),
            repo: local.name.clone(),
        }))
    }

    async fn exempt(
        &mut self,
        users: &[User],
        groups: usize,
        keys: usize,
        notes: &mut Vec<String>,
        what: &str,
    ) -> Result<Vec<Reader>, Error> {
        let mut readers = Vec::new();
        let mut unmatched = 0;
        for user in users {
            match self.matched(user).await? {
                Some(reader) => readers.push(reader),
                None => unmatched += 1,
            }
        }
        if unmatched > 0 {
            notes.push(format!(
                "{what}: {} without a kibotos account dropped",
                plural(unmatched, "user", "users")
            ));
        }
        if groups > 0 {
            notes.push(format!(
                "{what}: {} dropped; kibotos has no groups",
                plural(groups, "group", "groups")
            ));
        }
        if keys > 0 {
            notes.push(format!(
                "{what}: {} dropped",
                plural(keys, "access key", "access keys")
            ));
        }
        readers.sort_by(|a, b| a.username.cmp(&b.username));
        readers.dedup_by_key(|reader| reader.id);
        Ok(readers)
    }

    async fn branch_permissions(
        &mut self,
        key: &str,
        repo: &Repository,
        shared: &Shared,
        local: &Local,
    ) -> Result<Done, Error> {
        let Some(own) = self
            .optional::<RefRestriction>(&format!(
                "{BRANCH_PERMISSIONS}/projects/{key}/repos/{}/restrictions",
                repo.slug
            ))
            .await?
        else {
            return Ok(Done::skipped(
                "the token lacks repo admin, so branch permissions can't be read",
            ));
        };
        let mut notes = Vec::new();
        if shared.restrictions.is_none() {
            notes
                .push("project branch permissions need project admin and were not read".to_owned());
        }
        let mut wanted: Vec<(Matcher, Restriction, Vec<Reader>)> = Vec::new();
        for rule in shared.restrictions.iter().flatten().chain(&own) {
            let (matcher, kind) = match map::restriction(rule) {
                Ok(mapped) => mapped,
                Err(Skip(reason)) => {
                    notes.push(reason);
                    continue;
                }
            };
            let what = format!("{} on {matcher}", rule.kind);
            let exempt = self
                .exempt(
                    &rule.users,
                    rule.groups.len(),
                    rule.access_keys.len(),
                    &mut notes,
                    &what,
                )
                .await?;
            match wanted
                .iter_mut()
                .find(|(seen, held, _)| *seen == matcher && *held == kind)
            {
                Some((_, _, kept)) => {
                    kept.retain(|reader| exempt.iter().any(|e| e.id == reader.id));
                }
                None => wanted.push((matcher, kind, exempt)),
            }
        }
        let mut tx = self.db().begin().await.map_err(kibotos_db::Error::from)?;
        let current = branch_permissions::list(&mut tx, local.id).await?;
        let same = current.len() == wanted.len()
            && current
                .iter()
                .zip(&wanted)
                .all(|(held, (matcher, kind, exempt))| {
                    held.matcher == *matcher
                        && held.kind == *kind
                        && same_people(&held.exempt, exempt)
                });
        if !same {
            for held in &current {
                branch_permissions::delete(&mut tx, local.id, held.id).await?;
            }
            for (matcher, kind, exempt) in &wanted {
                let ids: Vec<i64> = exempt.iter().map(|reader| reader.id).collect();
                branch_permissions::create(
                    &mut tx,
                    local.id,
                    branch_permissions::NewPermission {
                        matcher,
                        kind: *kind,
                        exempt: &ids,
                    },
                )
                .await?;
            }
        }
        tx.commit().await.map_err(kibotos_db::Error::from)?;
        Ok(Done::changed(!same).with(notes).at(ItemTarget::Settings {
            owner: local.owner.clone(),
            repo: local.name.clone(),
        }))
    }

    async fn default_reviewers(
        &mut self,
        key: &str,
        repo: &Repository,
        shared: &Shared,
        local: &Local,
    ) -> Result<Done, Error> {
        let own: Vec<PullRequestCondition> = match self
            .client
            .get(
                &format!(
                    "{DEFAULT_REVIEWERS}/projects/{key}/repos/{}/conditions",
                    repo.slug
                ),
                &[],
            )
            .await
        {
            Ok(conditions) => conditions,
            Err(Error::Forbidden(_)) => {
                return Ok(Done::skipped(
                    "the token lacks repo admin, so default reviewers can't be read",
                ));
            }
            Err(err) => return Err(err),
        };
        let mut notes = Vec::new();
        if shared.conditions.is_none() {
            notes.push("project default reviewers need project admin and were not read".to_owned());
        }
        let mut wanted: Vec<(Matcher, Matcher, Vec<Reader>, u8)> = Vec::new();
        for condition in shared.conditions.iter().flatten().chain(&own) {
            let matchers = map::matcher(&condition.source_ref_matcher)
                .and_then(|source| Ok((source, map::matcher(&condition.target_ref_matcher)?)));
            let (source, target) = match matchers {
                Ok(pair) => pair,
                Err(Skip(reason)) => {
                    notes.push(format!("default reviewers {reason}"));
                    continue;
                }
            };
            let what = format!("default reviewers from {source} to {target}");
            let reviewers = self
                .exempt(
                    &condition.reviewers,
                    condition.reviewer_groups.len(),
                    0,
                    &mut notes,
                    &what,
                )
                .await?;
            let cap = u32::try_from(reviewers.len())
                .unwrap_or(u32::MAX)
                .min(MAX_CONDITION_APPROVALS);
            if condition.required_approvals > cap {
                notes.push(format!(
                    "{what}: {} required approvals lowered to {cap}",
                    condition.required_approvals
                ));
            }
            let required = u8::try_from(condition.required_approvals.min(cap)).unwrap_or(0);
            wanted.push((source, target, reviewers, required));
        }
        let mut tx = self.db().begin().await.map_err(kibotos_db::Error::from)?;
        let current = default_reviewers::list(&mut tx, local.id).await?;
        let same = current.len() == wanted.len()
            && current
                .iter()
                .zip(&wanted)
                .all(|(held, (source, target, reviewers, required))| {
                    held.source == *source
                        && held.target == *target
                        && held.required_approvals == *required
                        && same_people(&held.reviewers, reviewers)
                });
        if !same {
            for held in &current {
                default_reviewers::delete(&mut tx, local.id, held.id).await?;
            }
            for (source, target, reviewers, required) in &wanted {
                let ids: Vec<i64> = reviewers.iter().map(|reader| reader.id).collect();
                default_reviewers::create(
                    &mut tx,
                    local.id,
                    default_reviewers::NewCondition {
                        source,
                        target,
                        reviewers: &ids,
                        required: *required,
                    },
                )
                .await?;
            }
        }
        tx.commit().await.map_err(kibotos_db::Error::from)?;
        Ok(Done::changed(!same).with(notes).at(ItemTarget::Settings {
            owner: local.owner.clone(),
            repo: local.name.clone(),
        }))
    }

    async fn planned_comment(
        &mut self,
        local: &Local,
        note: &map::Note,
        found: Option<&crate::bitbucket::Anchor>,
    ) -> Result<PlannedComment, Error> {
        let mut body = text(&note.text);
        let mut placed = None;
        if let Some(found) = found {
            placed = match anchor(found) {
                Some(wanted) => {
                    let commit = Sha::parse(&wanted.commit).ok_or_else(|| {
                        Error::Refused(format!("anchor commit {} is not a sha", wanted.commit))
                    })?;
                    self.engine
                        .store
                        .parents(&local.owner, &local.name, &commit)
                        .await?
                        .map(|_| wanted)
                }
                None => None,
            };
            if placed.is_none() {
                body = unplaced(found, &body);
            }
        }
        Ok(PlannedComment {
            id: note.id,
            author: self.who(&note.author).await?,
            body,
            anchor: placed,
            created: note.created,
            updated: note.updated.max(note.created),
        })
    }

    async fn plan(
        &mut self,
        local: &Local,
        repo: &Repository,
        pull: &PullRequest,
        activities: &[Activity],
    ) -> Result<Plan, Error> {
        let mut notes = Vec::new();
        let author = self.who(&pull.author.user).await?;
        let fork = pull.from_ref.repository.id != repo.id;
        let source = if fork {
            format!(
                "{}/{}:{}",
                pull.from_ref.repository.project.key,
                pull.from_ref.repository.slug,
                pull.from_ref.display_id
            )
        } else {
            pull.from_ref.display_id.clone()
        };
        let target = pull.to_ref.display_id.clone();
        if source.is_empty() || target.is_empty() || source == target {
            return Err(Error::Refused(format!(
                "source {source:?} and target {target:?} must differ"
            )));
        }
        let head = full_sha(&pull.from_ref.latest_commit).ok_or_else(|| {
            Error::Refused(format!(
                "head commit {} is not a sha",
                pull.from_ref.latest_commit
            ))
        })?;
        let (state, closed) = match pull.state {
            PullStatus::Open if fork => {
                notes.push(
                    "open pull request from a fork imported as declined; kibotos pull requests can't come from another repository".to_owned(),
                );
                (PullState::Declined, Some(pull.updated_date))
            }
            PullStatus::Open => (PullState::Open, None),
            PullStatus::Merged => (
                PullState::Merged,
                Some(pull.closed_date.unwrap_or(pull.updated_date)),
            ),
            PullStatus::Declined => (
                PullState::Declined,
                Some(pull.closed_date.unwrap_or(pull.updated_date)),
            ),
        };
        let merged = activities
            .iter()
            .rev()
            .find(|activity| activity.action == Action::Merged);
        let mut merge = None;
        let mut merged_by = None;
        if state == PullState::Merged {
            merge = Some(
                self.merge_of(local, &target, &head, merged, &mut notes)
                    .await?,
            );
            if let Some(activity) = merged {
                merged_by = self.matched(&activity.user).await?.map(|reader| reader.id);
            }
        }
        let title = if pull.title.trim().is_empty() {
            NO_TEXT.to_owned()
        } else if pull.title.chars().count() > MAX_TITLE {
            notes.push(format!("title cut to {MAX_TITLE} characters"));
            map::cut(&pull.title, MAX_TITLE)
        } else {
            pull.title.clone()
        };
        let threads = self.threads(local, activities).await?;
        let events = self.events(activities, merge.as_ref()).await?;
        let reviews = self.reviews(pull, activities, author.user()).await?;
        let snapshot = if state == PullState::Open {
            None
        } else {
            self.compare_base(local, pull, merge.as_ref(), &head)
                .await?
        };
        Ok(Plan {
            author,
            title,
            body: pull.description.clone().unwrap_or_default(),
            source,
            target,
            head: head.as_str().to_owned(),
            state,
            draft: pull.draft,
            merge: merge.map(|(strategy, sha)| (strategy, sha.as_str().to_owned())),
            merged_by,
            created: pull.created_date,
            updated: pull.updated_date.max(pull.created_date),
            closed,
            threads,
            events,
            reviews,
            notes,
            snapshot,
        })
    }

    async fn merge_of(
        &mut self,
        local: &Local,
        target: &str,
        head: &Sha,
        merged: Option<&Activity>,
        notes: &mut Vec<String>,
    ) -> Result<(Strategy, Sha), Error> {
        let store = &self.engine.store;
        let recorded = merged
            .and_then(|activity| activity.commit.as_ref())
            .and_then(|commit| full_sha(&commit.id));
        let found = match recorded {
            Some(sha) => Some(sha),
            None => {
                store
                    .merge_commit(&local.owner, &local.name, target, head)
                    .await?
            }
        };
        let sha = found.unwrap_or_else(|| {
            notes.push("merge commit not found; the head is shown as merged".to_owned());
            head.clone()
        });
        let parents = store
            .parents(&local.owner, &local.name, &sha)
            .await?
            .unwrap_or_default();
        Ok((strategy(&parents, &sha, head), sha))
    }

    async fn threads(
        &mut self,
        local: &Local,
        activities: &[Activity],
    ) -> Result<Vec<PlannedThread>, Error> {
        let mut threads = Vec::new();
        for root in roots(activities) {
            let found = thread(&root, self.legacy);
            let planned_root = self
                .planned_comment(local, &found.root, found.anchor.as_ref())
                .await?;
            let mut replies = Vec::new();
            for reply in &found.replies {
                replies.push(self.planned_comment(local, reply, None).await?);
            }
            let mut tasks = Vec::new();
            for task in &found.tasks {
                let resolver = match &task.resolver {
                    Some(user) => self.matched(user).await?.map(|reader| reader.id),
                    None => None,
                };
                tasks.push(PlannedTask {
                    key: task.key.clone(),
                    author: self.who(&task.author).await?,
                    body: text(&task.text),
                    created: task.created,
                    resolved: task.resolved,
                    resolver,
                });
            }
            threads.push(PlannedThread {
                root: planned_root,
                replies,
                tasks,
            });
        }
        Ok(threads)
    }

    async fn events(
        &mut self,
        activities: &[Activity],
        merge: Option<&(Strategy, Sha)>,
    ) -> Result<Vec<PlannedEvent>, Error> {
        let mut events = Vec::new();
        for activity in activities {
            let event = match (activity.action, merge) {
                (Action::Approved, _) => Event::Approved,
                (Action::Unapproved, _) => Event::Unapproved,
                (Action::Reviewed, _) => Event::NeedsWork,
                (Action::Declined, _) => Event::Declined,
                (Action::Reopened, _) => Event::Reopened,
                (Action::Merged, Some((strategy, sha))) => Event::Merged {
                    strategy: *strategy,
                    sha: sha.as_str().to_owned(),
                },
                (Action::Merged | Action::Commented | Action::Other, _) => continue,
            };
            events.push(PlannedEvent {
                id: activity.id,
                actor: self.who(&activity.user).await?,
                event,
                created: activity.created_date,
            });
        }
        Ok(events)
    }

    async fn compare_base(
        &self,
        local: &Local,
        pull: &PullRequest,
        merge: Option<&(Strategy, Sha)>,
        head: &Sha,
    ) -> Result<Option<(Sha, Sha)>, Error> {
        let store = &self.engine.store;
        let base = match merge {
            Some((_, sha)) if sha != head => store
                .parents(&local.owner, &local.name, sha)
                .await?
                .and_then(|parents| parents.into_iter().next()),
            _ => full_sha(&pull.to_ref.latest_commit),
        };
        let Some(base) = base else {
            return Ok(None);
        };
        let present = store
            .parents(&local.owner, &local.name, &base)
            .await?
            .is_some()
            && store
                .parents(&local.owner, &local.name, head)
                .await?
                .is_some();
        Ok(present.then(|| (base, head.clone())))
    }

    async fn reviews(
        &mut self,
        pull: &PullRequest,
        activities: &[Activity],
        author: Option<i64>,
    ) -> Result<Vec<PlannedReview>, Error> {
        let mut found: BTreeMap<i64, PlannedReview> = BTreeMap::new();
        let approving = pull.participants.iter().filter(|participant| {
            participant.approved || participant.status == Some(ReviewStatus::Approved)
        });
        for participant in pull.reviewers.iter().chain(approving) {
            let Some(reader) = self.matched(&participant.user).await? else {
                continue;
            };
            if Some(reader.id) == author || found.contains_key(&reader.id) {
                continue;
            }
            let state = match participant.status {
                Some(ReviewStatus::Approved) => ReviewState::Approved,
                Some(ReviewStatus::NeedsWork) => ReviewState::NeedsWork,
                _ if participant.approved => ReviewState::Approved,
                _ => ReviewState::Pending,
            };
            let mut updated = pull.created_date;
            for activity in activities {
                let review = matches!(
                    activity.action,
                    Action::Approved | Action::Unapproved | Action::Reviewed
                );
                if review
                    && self
                        .matched(&activity.user)
                        .await?
                        .is_some_and(|by| by.id == reader.id)
                {
                    updated = updated.max(activity.created_date);
                }
            }
            found.insert(
                reader.id,
                PlannedReview {
                    reviewer: reader.id,
                    state,
                    commit: participant
                        .last_reviewed_commit
                        .as_deref()
                        .and_then(full_sha)
                        .map(|sha| sha.as_str().to_owned()),
                    updated,
                },
            );
        }
        Ok(found.into_values().collect())
    }

    async fn pull(
        &mut self,
        base: &str,
        local: &Local,
        repo: &Repository,
        pull: &PullRequest,
    ) -> Result<(Done, Option<Pin>), Error> {
        let mut activities: Vec<Activity> = self
            .client
            .all(&format!("{base}/pull-requests/{}/activities", pull.id), &[])
            .await?;
        activities.sort_by_key(|activity| (activity.created_date, activity.id));
        let plan = self.plan(local, repo, pull, &activities).await?;
        let print = fingerprint(
            &serde_json::to_value(&plan)
                .map_err(|err| Error::Decode("pull request".into(), err.to_string()))?,
        );
        let external = format!("{}/{}", repo.id, pull.id);
        let head =
            full_sha(&plan.head).ok_or_else(|| Error::Refused("head is not a sha".into()))?;
        let mut tx = self.db().begin().await.map_err(kibotos_db::Error::from)?;
        let found = imports::link(&mut tx, link(&self.base, LinkKind::Pull, &external)).await?;
        let row = match &found {
            Some(found) => imports::lock_pull(&mut tx, found.local_id).await?,
            None => None,
        };
        let pin = |number: i64| Pin {
            source: pull.id,
            number,
            head: head.clone(),
        };
        let target = |number: i64| ItemTarget::Pull {
            owner: local.owner.clone(),
            repo: local.name.clone(),
            number,
        };
        let mut notes = plan.notes.clone();
        let (row, status) = match (found, row) {
            (Some(found), Some(row)) if found.fingerprint == print => {
                let mut done = Done::new(ItemStatus::Unchanged).at(target(row.number));
                done.counts = plan.counts();
                return Ok((done, Some(pin(row.number))));
            }
            (Some(found), Some(row)) if row.updated_at > found.synced_at => {
                let done = Done::skipped("skipped: changed in kibotos since the last import")
                    .at(target(row.number));
                return Ok((done, None));
            }
            (Some(_), Some(row)) => {
                imports::update_pull(&mut tx, row.id, &Self::imported(local, &plan)).await?;
                (row, ItemStatus::Updated)
            }
            _ => {
                let row =
                    imports::insert_pull(&mut tx, pull.id, &Self::imported(local, &plan)).await?;
                if row.number != pull.id {
                    notes.push(format!("PR {} imported as #{}", pull.id, row.number));
                }
                (row, ItemStatus::Imported)
            }
        };
        self.write(&mut tx, local, row.id, &plan).await?;
        imports::set_link(
            &mut tx,
            link(&self.base, LinkKind::Pull, &external),
            row.id,
            &print,
        )
        .await?;
        tx.commit().await.map_err(kibotos_db::Error::from)?;
        if let Some((base, head)) = &plan.snapshot
            && let Err(err) = self.snapshot(local, row.id, base, head).await
        {
            tracing::warn!(job = self.job, pull = row.id, %err, "imported pull request snapshot failed");
            notes.push("its files could not be compared".to_owned());
        }
        let mut done = Done::new(status).with(notes).at(target(row.number));
        done.counts = plan.counts();
        Ok((done, Some(pin(row.number))))
    }

    fn imported<'p>(local: &Local, plan: &'p Plan) -> ImportedPull<'p> {
        ImportedPull {
            repo_id: local.id,
            author_id: plan.author.user(),
            external_author: plan.author.external(),
            title: &plan.title,
            body: &plan.body,
            source: &plan.source,
            target: &plan.target,
            head_sha: &plan.head,
            state: plan.state,
            draft: plan.draft,
            merge: plan
                .merge
                .as_ref()
                .map(|(strategy, sha)| (*strategy, sha.as_str())),
            merged_by: plan.merged_by,
            created_at: time(plan.created),
            updated_at: time(plan.updated),
            closed_at: plan.closed.map(time),
        }
    }

    async fn snapshot(&self, local: &Local, id: i64, base: &Sha, head: &Sha) -> Result<(), Error> {
        let found = self
            .engine
            .store
            .snapshot(&local.owner, &local.name, base, head)
            .await?;
        let mut conn = self.db().acquire().await.map_err(kibotos_db::Error::from)?;
        pulls::save_snapshot(
            &mut conn,
            id,
            Snapshot {
                base_sha: found.base.as_str(),
                merge_base_sha: found.merge_base.as_ref().map(Sha::as_str),
                ahead: found.ahead,
                mergeability: &found.mergeability,
            },
        )
        .await?;
        Ok(())
    }

    async fn write(
        &self,
        conn: &mut PgConnection,
        local: &Local,
        pr_id: i64,
        plan: &Plan,
    ) -> Result<(), Error> {
        for thread in &plan.threads {
            let root = self.comment(conn, pr_id, None, &thread.root).await?;
            for reply in &thread.replies {
                self.comment(conn, pr_id, Some(root), reply).await?;
            }
            for task in &thread.tasks {
                self.task(conn, pr_id, root, task).await?;
            }
        }
        for event in &plan.events {
            let external = event.id.to_string();
            let found =
                imports::link(conn, link(&self.base, LinkKind::Activity, &external)).await?;
            if let Some(found) = found
                && imports::event_exists(conn, pr_id, found.local_id).await?
            {
                continue;
            }
            let id = imports::insert_event(
                conn,
                &ImportedEvent {
                    repo_id: local.id,
                    pr_id,
                    actor_id: event.actor.user(),
                    external_actor: event.actor.external(),
                    event: &event.event,
                    created_at: time(event.created),
                },
            )
            .await?;
            imports::set_link(
                conn,
                link(&self.base, LinkKind::Activity, &external),
                id,
                &[0; 32],
            )
            .await?;
        }
        let reviews: Vec<ImportedReview<'_>> = plan
            .reviews
            .iter()
            .map(|review| ImportedReview {
                reviewer_id: review.reviewer,
                state: review.state,
                commit_sha: review.commit.as_deref(),
                updated_at: time(review.updated),
            })
            .collect();
        imports::set_reviews(conn, pr_id, &reviews).await?;
        Ok(())
    }

    async fn comment(
        &self,
        conn: &mut PgConnection,
        pr_id: i64,
        parent: Option<i64>,
        planned: &PlannedComment,
    ) -> Result<i64, Error> {
        let print = fingerprint(
            &serde_json::to_value(planned)
                .map_err(|err| Error::Decode("comment".into(), err.to_string()))?,
        );
        let external = planned.id.to_string();
        let anchor = planned.anchor.as_ref().map(|anchor| DbAnchor {
            path: &anchor.path,
            side: anchor.side,
            line: anchor.line,
            commit_sha: &anchor.commit,
        });
        let comment = ImportedComment {
            pr_id,
            parent_id: parent,
            author_id: planned.author.user(),
            external_author: planned.author.external(),
            body: &planned.body,
            anchor,
            created_at: time(planned.created),
            updated_at: time(planned.updated),
        };
        let found = imports::link(conn, link(&self.base, LinkKind::Comment, &external)).await?;
        if let Some(found) = found {
            match imports::comment_edited_since(conn, pr_id, found.local_id, found.synced_at)
                .await?
            {
                Some(_) if found.fingerprint == print => return Ok(found.local_id),
                Some(true) => return Ok(found.local_id),
                Some(false) => {
                    imports::update_comment(conn, found.local_id, &comment).await?;
                    imports::set_link(
                        conn,
                        link(&self.base, LinkKind::Comment, &external),
                        found.local_id,
                        &print,
                    )
                    .await?;
                    return Ok(found.local_id);
                }
                None => {}
            }
        }
        let id = imports::insert_comment(conn, &comment).await?;
        imports::set_link(
            conn,
            link(&self.base, LinkKind::Comment, &external),
            id,
            &print,
        )
        .await?;
        Ok(id)
    }

    async fn task(
        &self,
        conn: &mut PgConnection,
        pr_id: i64,
        comment_id: i64,
        planned: &PlannedTask,
    ) -> Result<(), Error> {
        let print = fingerprint(
            &serde_json::to_value(planned)
                .map_err(|err| Error::Decode("task".into(), err.to_string()))?,
        );
        let task = ImportedTask {
            pr_id,
            comment_id: Some(comment_id),
            author_id: planned.author.user(),
            external_author: planned.author.external(),
            body: &planned.body,
            state: if planned.resolved.is_some() {
                TaskState::Resolved
            } else {
                TaskState::Open
            },
            resolved_by: planned.resolver.filter(|_| planned.resolved.is_some()),
            created_at: time(planned.created),
            resolved_at: planned.resolved.map(time),
        };
        let found = imports::link(conn, link(&self.base, LinkKind::Task, &planned.key)).await?;
        if let Some(found) = found
            && imports::task_exists(conn, pr_id, found.local_id).await?
        {
            if found.fingerprint != print {
                imports::update_task(conn, found.local_id, &task).await?;
                imports::set_link(
                    conn,
                    link(&self.base, LinkKind::Task, &planned.key),
                    found.local_id,
                    &print,
                )
                .await?;
            }
            return Ok(());
        }
        let id = imports::insert_task(conn, &task).await?;
        imports::set_link(
            conn,
            link(&self.base, LinkKind::Task, &planned.key),
            id,
            &print,
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(links: &serde_json::Value) -> Repository {
        serde_json::from_value(serde_json::json!({
            "id": 1, "slug": "app", "name": "App", "links": { "clone": links }
        }))
        .unwrap()
    }

    #[test]
    fn requests_accept_https_and_loopback_http_only() {
        let ok = Request::parse(
            " https://git.example.com/bitbucket/ ",
            " PRJ ",
            Some(" app "),
        )
        .unwrap();
        assert_eq!(ok.base_url(), "https://git.example.com/bitbucket");
        assert_eq!(
            (ok.project.as_str(), ok.repo.as_deref()),
            ("PRJ", Some("app"))
        );
        for url in [
            "http://127.0.0.1:7990",
            "http://localhost:7990/",
            "http://[::1]:7990",
        ] {
            assert!(Request::parse(url, "PRJ", None).is_ok(), "{url}");
        }
        assert_eq!(
            Request::parse("https://h", "PRJ", Some("")).unwrap().repo,
            None
        );
        for (url, project, repo, field) in [
            ("http://git.example.com", "PRJ", None, "url"),
            ("ftp://git.example.com", "PRJ", None, "url"),
            ("https://user:pw@git.example.com", "PRJ", None, "url"),
            ("https://git.example.com?x=1", "PRJ", None, "url"),
            ("https://git.example.com#x", "PRJ", None, "url"),
            ("not a url", "PRJ", None, "url"),
            ("https://git.example.com", "~alice", None, "project"),
            ("https://git.example.com", "1PRJ", None, "project"),
            ("https://git.example.com", "PR-J", None, "project"),
            ("https://git.example.com", "", None, "project"),
            ("https://git.example.com", "PRJ", Some("a/b"), "repo"),
        ] {
            assert_eq!(
                Request::parse(url, project, repo).unwrap_err().field,
                field,
                "{url} {project} {repo:?}"
            );
        }
        let long = format!("https://h/{}", "a".repeat(MAX_URL));
        assert_eq!(Request::parse(&long, "PRJ", None).unwrap_err().field, "url");
    }

    #[test]
    fn clone_links_must_share_the_origin_and_lose_their_userinfo() {
        let base = Url::parse("https://git.example.com/bb").unwrap();
        let repo = repository(&serde_json::json!([
            { "href": "ssh://git@git.example.com:7999/prj/app.git", "name": "ssh" },
            { "href": "https://alice@git.example.com/bb/scm/prj/app.git", "name": "http" }
        ]));
        assert_eq!(
            clone_url(&base, &repo).unwrap().as_str(),
            "https://git.example.com/bb/scm/prj/app.git"
        );
        for links in [
            serde_json::json!([{ "href": "https://evil.example.com/scm/prj/app.git", "name": "http" }]),
            serde_json::json!([{ "href": "http://git.example.com/scm/prj/app.git", "name": "http" }]),
            serde_json::json!([{ "href": "ssh://git@git.example.com/prj/app.git", "name": "ssh" }]),
            serde_json::json!([]),
        ] {
            assert!(clone_url(&base, &repository(&links)).is_err(), "{links}");
        }
        let elsewhere = repository(&serde_json::json!([
            { "href": "https://bitbucket.corp:8443/scm/prj/app.git", "name": "http" }
        ]));
        assert_eq!(
            clone_url(&base, &elsewhere).unwrap_err().to_string(),
            "Bitbucket's clone links use https://bitbucket.corp:8443; run the import with that URL"
        );
    }
}
