use std::collections::VecDeque;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use kibotos_core::ci::{self, ConfigError, JobStatus, Trigger};
use kibotos_core::{Action, permits};
use kibotos_db::jobs::{self, Job, LogChunk};
use kibotos_db::pipelines::{self, PipelineSummary};
use kibotos_db::pulls;
use kibotos_db::repos::RepoAccess;
use kibotos_git::Rev;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::{Receiver, error::RecvError};
use utoipa::{IntoParams, ToSchema};

use super::{Json, Page, Path, Query, check_required};
use crate::app::AppState;
use crate::auth::{self, Auth, ClientIp};
use crate::ci::{Enqueued, Signal, StreamPermit, Target, Viewer, enqueue};
use crate::error::{AppError, ErrorBody};

const MAX_BRANCH: usize = 255;
const MAX_LOG_PAGE: i64 = 1000;
const REREAD: Duration = Duration::from_secs(10);
const KEEPALIVE: Duration = Duration::from_secs(15);

#[derive(Debug, Serialize, ToSchema)]
pub struct PipelinePage {
    pipelines: Vec<PipelineSummary>,
    more: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PipelineCan {
    cancel: bool,
    retry: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Pipeline {
    #[serde(flatten)]
    summary: PipelineSummary,
    /// Why .kibotos-ci.yml was refused; the pipeline then failed without jobs
    #[schema(required = true)]
    config_errors: Option<Vec<ConfigError>>,
    /// In file order
    jobs: Vec<Job>,
    can: PipelineCan,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LogPage {
    chunks: Vec<LogChunk>,
    status: JobStatus,
    more: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PipelineFilter {
    /// A branch name or a full ref like refs/pull/3/head
    #[serde(rename = "ref")]
    #[param(rename = "ref")]
    refname: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    /// Run on this branch's tip; send this or pull
    #[serde(default)]
    branch: Option<String>,
    /// Run on this open pull request's head
    #[serde(default)]
    pull: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LogQuery {
    /// Only chunks after this seq; -1 when absent
    #[param(minimum = -1)]
    after: Option<i32>,
    /// 1000 when absent
    #[param(minimum = 1, maximum = 1000)]
    limit: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StreamQuery {
    /// Only chunks after this seq; a Last-Event-ID header wins over it
    #[param(minimum = -1)]
    after: Option<i32>,
}

pub(super) fn writer(auth: Option<&Auth>, access: &RepoAccess) -> bool {
    auth.is_some_and(|auth| auth.require(Action::Write).is_ok())
        && permits(access.repo.visibility, access.role, Action::Write)
}

async fn present(
    state: &AppState,
    access: &RepoAccess,
    auth: Option<&Auth>,
    id: i64,
) -> Result<Pipeline, AppError> {
    let found = pipelines::find(&state.db, access.repo.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let finished = found.summary.status.finished();
    let write = writer(auth, access);
    Ok(Pipeline {
        summary: found.summary,
        config_errors: found.config_errors,
        jobs: found.jobs,
        can: PipelineCan {
            cancel: write && !finished,
            retry: write && finished,
        },
    })
}

async fn run(
    state: &AppState,
    access: &RepoAccess,
    auth: &Auth,
    target: &Target,
) -> Result<(StatusCode, Json<Pipeline>), AppError> {
    let short = &target.sha[..target.sha.len().min(7)];
    match enqueue(&state.db, &state.repos, &access.repo, target).await? {
        Enqueued::Queued(id) | Enqueued::Invalid(id) => {
            let pipeline = present(state, access, Some(auth), id).await?;
            Ok((StatusCode::CREATED, Json(pipeline)))
        }
        Enqueued::NoConfig => Err(AppError::invalid(
            "config",
            format!("there is no {} at {short}", ci::FILE),
        )),
        Enqueued::NoJobs => Err(AppError::invalid(
            "config",
            format!("no job in {} runs on {}", ci::FILE, target.refname),
        )),
        Enqueued::Exists => Err(AppError::internal("a manual pipeline was deduplicated")),
    }
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/pipelines",
    operation_id = "list_pipelines",
    tag = "pipelines",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        PipelineFilter,
        Page,
    ),
    responses(
        (status = 200, description = "Pipelines, newest first, 50 per page", body = PipelinePage),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found, also for a private repository you cannot read", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(filter): Query<PipelineFilter>,
    Query(page): Query<Page>,
) -> Result<Json<PipelinePage>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let page = page.number()?;
    let refname = filter.refname.map(|refname| {
        if refname.starts_with("refs/") {
            refname
        } else {
            format!("refs/heads/{refname}")
        }
    });
    let (pipelines, more) =
        pipelines::list(&state.db, access.repo.id, refname.as_deref(), page).await?;
    Ok(Json(PipelinePage { pipelines, more }))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pipelines",
    operation_id = "run_pipeline",
    tag = "pipelines",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = RunRequest,
    responses(
        (status = 201, description = "A manual pipeline from .kibotos-ci.yml at the branch tip or pull request head; failed with config_errors when the file is invalid", body = Pipeline),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below developer or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid branch (missing or unknown), pull (unknown or not open), or config (no file, or no job runs on this trigger)", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<RunRequest>,
) -> Result<(StatusCode, Json<Pipeline>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Write).await?;
    let repo = &access.repo;
    let target = match (request.branch, request.pull) {
        (Some(branch), None) => {
            check_required("branch", &branch, MAX_BRANCH)?;
            let unknown = || AppError::invalid("branch", format!("there is no branch {branch}"));
            if Rev::parse(&branch).is_none() {
                return Err(unknown());
            }
            let tips = state
                .repos
                .tips(&repo.owner, &repo.name, &branch, &branch)
                .await?;
            let sha = tips.source.ok_or_else(unknown)?;
            Target {
                refname: format!("refs/heads/{branch}"),
                sha: sha.as_str().to_owned(),
                pull: None,
                trigger: Trigger::Manual,
                actor: Some(auth.user.id),
            }
        }
        (None, Some(number)) => {
            let pull = pulls::find(&state.db, repo.id, number)
                .await?
                .ok_or_else(|| {
                    AppError::invalid("pull", format!("there is no pull request #{number}"))
                })?;
            if pull.summary.state != kibotos_core::PullState::Open {
                return Err(AppError::invalid(
                    "pull",
                    format!("pull request #{number} is not open"),
                ));
            }
            Target {
                refname: format!("refs/pull/{number}/head"),
                sha: pull.head_sha,
                pull: Some(pull.summary.id),
                trigger: Trigger::Manual,
                actor: Some(auth.user.id),
            }
        }
        _ => return Err(AppError::invalid("branch", "send either branch or pull")),
    };
    run(&state, &access, &auth, &target).await
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/pipelines/{id}",
    operation_id = "show_pipeline",
    tag = "pipelines",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Pipeline id"),
    ),
    responses(
        (status = 200, description = "The pipeline with its jobs and what you may do to it", body = Pipeline),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pipeline", body = ErrorBody),
    )
)]
pub async fn show(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<Json<Pipeline>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    Ok(Json(present(&state, &access, auth.as_ref(), id).await?))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pipelines/{id}/cancel",
    operation_id = "cancel_pipeline",
    tag = "pipelines",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Pipeline id"),
    ),
    responses(
        (status = 200, description = "Canceled: waiting jobs at once, running jobs too, with a line in their log; their runner stops them within 5 s", body = Pipeline),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below developer or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pipeline", body = ErrorBody),
        (status = 409, description = "finished", body = ErrorBody),
    )
)]
pub async fn cancel(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<Json<Pipeline>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Write).await?;
    if !pipelines::cancel(&state.db, access.repo.id, id, &auth.user.username).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(
        repo = access.repo.id,
        pipeline = id,
        by = auth.user.id,
        "pipeline canceled"
    );
    Ok(Json(present(&state, &access, Some(&auth), id).await?))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/pipelines/{id}/retry",
    operation_id = "retry_pipeline",
    tag = "pipelines",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Pipeline id"),
    ),
    responses(
        (status = 201, description = "A new manual pipeline for the same ref, commit and pull request", body = Pipeline),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below developer or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the pipeline", body = ErrorBody),
        (status = 409, description = "not_finished", body = ErrorBody),
        (status = 422, description = "invalid config: the file or its jobs for this trigger are gone", body = ErrorBody),
    )
)]
pub async fn retry(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<(StatusCode, Json<Pipeline>), AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Write).await?;
    let found = pipelines::find(&state.db, access.repo.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    if !found.summary.status.finished() {
        return Err(kibotos_db::Error::NotFinished.into());
    }
    let target = Target {
        refname: found.summary.refname,
        sha: found.summary.commit_sha,
        pull: found.pr_id,
        trigger: Trigger::Manual,
        actor: Some(auth.user.id),
    };
    run(&state, &access, &auth, &target).await
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/jobs/{id}",
    operation_id = "show_job",
    tag = "pipelines",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Job id"),
    ),
    responses(
        (status = 200, description = "The job", body = Job),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the job", body = ErrorBody),
    )
)]
pub async fn job(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<Json<Job>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let job = jobs::find(&state.db, access.repo.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(job))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/jobs/{id}/log",
    operation_id = "job_log",
    tag = "pipelines",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Job id"),
        LogQuery,
    ),
    responses(
        (status = 200, description = "Log chunks after the seq in order, and the job's status", body = LogPage),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the job", body = ErrorBody),
        (status = 422, description = "invalid after (below -1) or limit (not 1 to 1000)", body = ErrorBody),
    )
)]
pub async fn log(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, id)): Path<(String, String, i64)>,
    Query(query): Query<LogQuery>,
) -> Result<Json<LogPage>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let after = query.after.unwrap_or(-1);
    if after < -1 {
        return Err(AppError::invalid("after", "after must be -1 or more"));
    }
    let limit = query.limit.unwrap_or(MAX_LOG_PAGE);
    if !(1..=MAX_LOG_PAGE).contains(&limit) {
        return Err(AppError::invalid("limit", "limit must be 1 to 1000"));
    }
    let job = jobs::find(&state.db, access.repo.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let (chunks, more) = jobs::log(&state.db, id, after, limit).await?;
    Ok(Json(LogPage {
        chunks,
        status: job.status,
        more,
    }))
}

struct Follow {
    state: AppState,
    headers: HeaderMap,
    owner: String,
    name: String,
    repo_id: i64,
    job: i64,
    after: i32,
    signals: Receiver<Signal>,
    queue: VecDeque<Result<Event, axum::Error>>,
    done: bool,
    _permit: StreamPermit,
}

impl Follow {
    async fn read(&mut self) -> Result<(), AppError> {
        let auth = auth::authenticate(&self.headers, &self.state).await?;
        let access = auth::repo(
            &self.state,
            auth.as_ref(),
            &self.owner,
            &self.name,
            Action::Read,
        )
        .await?;
        if access.repo.id != self.repo_id {
            return Err(AppError::NotFound);
        }
        let Some(status) = jobs::status(&self.state.db, self.job).await? else {
            self.done = true;
            return Ok(());
        };
        let (chunks, more) = jobs::log(&self.state.db, self.job, self.after, MAX_LOG_PAGE).await?;
        for chunk in chunks {
            self.after = chunk.seq;
            self.queue.push_back(
                Event::default()
                    .event("chunk")
                    .id(chunk.seq.to_string())
                    .json_data(&chunk),
            );
        }
        if status.finished() && !more {
            self.queue.push_back(
                Event::default()
                    .event("status")
                    .json_data(serde_json::json!({ "status": status })),
            );
            self.done = true;
        }
        Ok(())
    }

    async fn next(mut self) -> Option<(Result<Event, axum::Error>, Self)> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Some((event, self));
            }
            if self.done {
                return None;
            }
            match self.read().await {
                Ok(()) => {}
                Err(AppError::NotFound | AppError::Forbidden) => return None,
                Err(err) => {
                    tracing::warn!(%err, job = self.job, "live log stopped");
                    return None;
                }
            }
            if !self.queue.is_empty() || self.done {
                continue;
            }
            tokio::select! {
                () = self.state.hub.stopped() => return None,
                () = tokio::time::sleep(REREAD) => {}
                () = wake(&mut self.signals, self.job) => {}
            }
        }
    }
}

async fn wake(signals: &mut Receiver<Signal>, job: i64) {
    loop {
        match signals.recv().await {
            Ok(Signal::Job(id)) if id != job => {}
            Err(RecvError::Closed) => std::future::pending::<()>().await,
            Ok(_) | Err(RecvError::Lagged(_)) => return,
        }
    }
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/jobs/{id}/log/stream",
    operation_id = "stream_job_log",
    tag = "pipelines",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Job id"),
        StreamQuery,
        ("Last-Event-ID" = Option<i32>, Header, description = "The last chunk seq received; sent by EventSource on reconnect"),
    ),
    responses(
        (status = 200, description = "Server-sent events: `chunk` with id = seq and data {seq, text}, then one `status` with data {status} once the job has finished, and the stream closes. A comment line keeps the stream alive every 15 s", content_type = "text/event-stream", body = String),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the job", body = ErrorBody),
        (status = 422, description = "invalid after (below -1)", body = ErrorBody),
        (status = 503, description = "too_many_streams: this viewer has 16 live logs open, anonymous viewers 256, or the server 512", body = ErrorBody),
    )
)]
pub async fn stream(
    State(state): State<AppState>,
    auth: Option<Auth>,
    ClientIp(ip): ClientIp,
    Path((owner, name, id)): Path<(String, String, i64)>,
    Query(query): Query<StreamQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, axum::Error>>>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let resumed = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse().ok());
    let after = resumed.or(query.after).unwrap_or(-1);
    if after < -1 {
        return Err(AppError::invalid("after", "after must be -1 or more"));
    }
    jobs::find(&state.db, access.repo.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let viewer = auth.map_or(Viewer::Anonymous(ip), |auth| Viewer::User(auth.user.id));
    let permit = state.streams.open(viewer).ok_or(AppError::TooManyStreams)?;
    let follow = Follow {
        signals: state.hub.subscribe(),
        state,
        headers,
        owner,
        name,
        repo_id: access.repo.id,
        job: id,
        after,
        queue: VecDeque::new(),
        done: false,
        _permit: permit,
    };
    Ok(Sse::new(futures_util::stream::unfold(follow, Follow::next))
        .keep_alive(KeepAlive::new().interval(KEEPALIVE)))
}

#[cfg(test)]
pub(super) mod tests {
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use futures_util::StreamExt;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::{Reply, TestApp, unknown};
    use crate::auth::COOKIE;

    pub(in crate::api) const CONFIG: &str = "\
jobs:
  build:
    image: alpine:3.22
    script: [echo start, echo end]
  test:
    image: alpine:3.22
    needs: [build]
    script: [make test]
";
    pub(in crate::api) const PIPELINES: &str = "/repos/alice/kibotos/pipelines";
    const JOBS: &str = "/repos/alice/kibotos/jobs";

    pub(in crate::api) struct Ci {
        pub app: TestApp,
        pub bob: String,
        pub carol: String,
        pub dave: String,
        pub runner: String,
    }

    pub(in crate::api) async fn ci(db: PgPool, config: &str) -> Ci {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let carol = app.signup("carol").await;
        let dave = app.signup("dave").await;
        app.repo(&alice, "kibotos", "private").await;
        for (user, role) in [("bob", "developer"), ("carol", "reporter")] {
            let reply = app
                .put(&format!("/repos/alice/kibotos/collaborators/{user}"))
                .cookie(&alice)
                .json(json!({ "role": role }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        }
        app.commit(
            "alice",
            "kibotos",
            "main",
            &[(".kibotos-ci.yml", config.as_bytes())],
        );
        let runner = app.runner("one").await;
        Ci {
            app,
            bob,
            carol,
            dave,
            runner,
        }
    }

    pub(in crate::api) async fn run(ci: &Ci, body: Value) -> Value {
        let reply = ci
            .app
            .post(PIPELINES)
            .cookie(&ci.bob)
            .json(body)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json
    }

    pub(in crate::api) async fn claim(ci: &Ci) -> Value {
        let reply = ci.app.post("/runner/claim").bearer(&ci.runner).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        reply.json
    }

    pub(in crate::api) async fn finish(ci: &Ci, claim: &Value, exit_code: Option<i32>) {
        let id = claim["job"]["id"].as_i64().unwrap();
        let reply = ci
            .app
            .post(&format!("/runner/jobs/{id}/finish"))
            .bearer(&ci.runner)
            .json(json!({ "attempt": claim["job"]["attempt"], "exit_code": exit_code }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{reply:?}");
    }

    fn refused(reply: &Reply, status: StatusCode, code: &str) {
        assert_eq!((reply.status, reply.code()), (status, code), "{reply:?}");
    }

    fn invalid(reply: &Reply, field: &str) {
        assert_eq!(
            (reply.status, reply.code(), reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
            "{reply:?}"
        );
    }

    #[sqlx::test]
    async fn a_developer_runs_a_pipeline_that_readers_can_see(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        let created = run(&ci, json!({ "branch": "main" })).await;
        let id = created["id"].as_i64().unwrap();
        assert_eq!(created["status"], "queued");
        assert_eq!(created["trigger"], "manual");
        assert_eq!(created["ref"], "refs/heads/main");
        assert_eq!(created["branch"], "main");
        assert_eq!(created["pull"], Value::Null);
        assert_eq!(created["actor"], "bob");
        assert_eq!(created["config_errors"], Value::Null);
        assert_eq!(created["can"], json!({ "cancel": true, "retry": false }));
        let jobs: Vec<(&str, &str, i64, &Value)> = created["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|job| {
                (
                    job["name"].as_str().unwrap(),
                    job["status"].as_str().unwrap(),
                    job["stage"].as_i64().unwrap(),
                    &job["needs"],
                )
            })
            .collect();
        assert_eq!(
            jobs,
            [
                ("build", "queued", 0, &json!([])),
                ("test", "pending", 1, &json!(["build"])),
            ]
        );

        let reply = app
            .get(&format!("{PIPELINES}/{id}"))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.json["can"],
            json!({ "cancel": false, "retry": false })
        );
        let reply = app.get(PIPELINES).cookie(&ci.carol).send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json["more"], false);
        assert_eq!(reply.json["pipelines"][0]["id"], id);
        assert!(reply.json["pipelines"][0].get("jobs").is_none());

        for (who, path) in [
            (None, PIPELINES.to_owned()),
            (Some(&ci.dave), PIPELINES.to_owned()),
            (Some(&ci.dave), format!("{PIPELINES}/{id}")),
            (Some(&ci.carol), format!("{PIPELINES}/{}", id + 100)),
        ] {
            let mut call = app.get(&path);
            if let Some(cookie) = who {
                call = call.cookie(cookie);
            }
            refused(&call.send().await, StatusCode::NOT_FOUND, "not_found");
        }
        let reply = app.get(PIPELINES).bearer(&ci.runner).send().await;
        refused(&reply, StatusCode::NOT_FOUND, "not_found");
    }

    #[sqlx::test]
    async fn runs_are_refused_with_the_field_at_fault(db: PgPool) {
        let ci = ci(
            db,
            "jobs:\n  lint: {image: x, script: [x], only: {branches: [main]}}\n",
        )
        .await;
        let app = &ci.app;
        let post = |cookie: &str, body: Value| app.post(PIPELINES).cookie(cookie).json(body);
        for body in [
            json!({}),
            json!({ "branch": "main", "pull": 1 }),
            json!({ "branch": "" }),
            json!({ "branch": "gone" }),
            json!({ "branch": "a..b" }),
        ] {
            invalid(&post(&ci.bob, body).send().await, "branch");
        }
        invalid(&post(&ci.bob, json!({ "pull": 7 })).send().await, "pull");
        app.branch("alice", "kibotos", "other", "main");
        invalid(
            &post(&ci.bob, json!({ "branch": "other" })).send().await,
            "config",
        );
        app.commit("alice", "kibotos", "bare", &[("x", b"x")]);
        let reply = post(&ci.bob, json!({ "branch": "bare" })).send().await;
        invalid(&reply, "config");
        assert!(
            reply.json["error"]["message"]
                .as_str()
                .unwrap()
                .contains("there is no .kibotos-ci.yml")
        );

        refused(
            &post(&ci.carol, json!({ "branch": "main" })).send().await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        refused(
            &post(&ci.dave, json!({ "branch": "main" })).send().await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        let reply = app
            .post(PIPELINES)
            .json(json!({ "branch": "main" }))
            .send()
            .await;
        refused(&reply, StatusCode::UNAUTHORIZED, "unauthenticated");
        let reply = app
            .post(PIPELINES)
            .bearer(&ci.runner)
            .json(json!({ "branch": "main" }))
            .send()
            .await;
        refused(&reply, StatusCode::UNAUTHORIZED, "unauthenticated");
        let read = app.token(&ci.bob, &["repo:read"]).await;
        let reply = app
            .post(PIPELINES)
            .bearer(&read)
            .json(json!({ "branch": "main" }))
            .send()
            .await;
        refused(&reply, StatusCode::FORBIDDEN, "forbidden");
        let reply = post(&ci.bob, json!({ "branch": "main" })).send().await;
        assert_eq!(reply.status, StatusCode::CREATED);
    }

    #[sqlx::test]
    async fn an_invalid_config_fails_the_pipeline_with_its_errors(db: PgPool) {
        let ci = ci(db, &CONFIG.replace("needs: [build]", "needs: [biuld]")).await;
        let created = run(&ci, json!({ "branch": "main" })).await;
        assert_eq!(created["status"], "failed");
        assert_eq!(created["jobs"], json!([]));
        assert_eq!(
            created["config_errors"],
            json!([{ "line": 7, "column": 13, "path": "jobs.test.needs[0]", "message": "unknown job \"biuld\"" }])
        );
        assert_eq!(created["can"], json!({ "cancel": false, "retry": true }));
    }

    #[sqlx::test]
    async fn cancel_and_retry(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        let id = run(&ci, json!({ "branch": "main" })).await["id"]
            .as_i64()
            .unwrap();
        let url = |action: &str| format!("{PIPELINES}/{id}/{action}");
        refused(
            &app.post(&url("retry")).cookie(&ci.bob).send().await,
            StatusCode::CONFLICT,
            "not_finished",
        );
        refused(
            &app.post(&url("cancel")).cookie(&ci.carol).send().await,
            StatusCode::FORBIDDEN,
            "forbidden",
        );
        refused(
            &app.post(&url("cancel")).cookie(&ci.dave).send().await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(
            &app.post(&url("cancel")).send().await,
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
        );
        let reply = app.post(&url("cancel")).cookie(&ci.bob).send().await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["status"], "canceled");
        assert_eq!(reply.json["can"], json!({ "cancel": false, "retry": true }));
        refused(
            &app.post(&url("cancel")).cookie(&ci.bob).send().await,
            StatusCode::CONFLICT,
            "finished",
        );
        let reply = app.post(&url("retry")).cookie(&ci.bob).send().await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        assert_ne!(reply.json["id"], id);
        assert_eq!(
            (
                &reply.json["trigger"],
                &reply.json["ref"],
                &reply.json["status"]
            ),
            (
                &json!("manual"),
                &json!("refs/heads/main"),
                &json!("queued")
            )
        );
        refused(
            &app.post(&format!("{PIPELINES}/{}/retry", id + 100))
                .cookie(&ci.bob)
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
    }

    #[sqlx::test]
    async fn list_filters_by_ref_and_checks_the_page(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        app.branch("alice", "kibotos", "next", "main");
        let main = run(&ci, json!({ "branch": "main" })).await["id"].clone();
        let next = run(&ci, json!({ "branch": "next" })).await["id"].clone();
        let ids = |reply: Reply| -> Vec<Value> {
            reply.json["pipelines"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["id"].clone())
                .collect()
        };
        let all = app.get(PIPELINES).cookie(&ci.carol).send().await;
        assert_eq!(ids(all), [next.clone(), main.clone()]);
        for filter in ["main", "refs/heads/main"] {
            let reply = app
                .get(&format!("{PIPELINES}?ref={filter}"))
                .cookie(&ci.carol)
                .send()
                .await;
            assert_eq!(ids(reply), std::slice::from_ref(&main), "{filter}");
        }
        invalid(
            &app.get(&format!("{PIPELINES}?page=0"))
                .cookie(&ci.carol)
                .send()
                .await,
            "page",
        );
    }

    #[sqlx::test]
    async fn jobs_and_their_logs_are_read_in_pages(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        run(&ci, json!({ "branch": "main" })).await;
        let claim = claim(&ci).await;
        let job = claim["job"]["id"].as_i64().unwrap();
        for (seq, text) in ["\u{1b}[32mstart\u{1b}[0m\r\n", "end\n"]
            .into_iter()
            .enumerate()
        {
            let reply = app
                .post(&format!("/runner/jobs/{job}/log"))
                .bearer(&ci.runner)
                .json(json!({ "attempt": 1, "seq": seq, "text": text }))
                .send()
                .await;
            assert_eq!(reply.json, json!({ "truncated": false }), "{reply:?}");
        }
        let reply = app
            .get(&format!("{JOBS}/{job}"))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            (
                &reply.json["name"],
                &reply.json["status"],
                &reply.json["runner"],
                &reply.json["attempt"]
            ),
            (&json!("build"), &json!("running"), &json!("one"), &json!(1))
        );
        let reply = app
            .get(&format!("{JOBS}/{job}/log"))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(
            reply.json,
            json!({ "chunks": [{ "seq": 0, "text": "start\n" }, { "seq": 1, "text": "end\n" }], "status": "running", "more": false })
        );
        let reply = app
            .get(&format!("{JOBS}/{job}/log?after=0&limit=1"))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(reply.json["chunks"], json!([{ "seq": 1, "text": "end\n" }]));
        assert_eq!(reply.json["more"], false);
        let reply = app
            .get(&format!("{JOBS}/{job}/log?after=-1&limit=1"))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(reply.json["more"], true);
        invalid(
            &app.get(&format!("{JOBS}/{job}/log?after=-2"))
                .cookie(&ci.carol)
                .send()
                .await,
            "after",
        );
        for limit in [0, 1001] {
            invalid(
                &app.get(&format!("{JOBS}/{job}/log?limit={limit}"))
                    .cookie(&ci.carol)
                    .send()
                    .await,
                "limit",
            );
        }
        for path in [
            format!("{JOBS}/{job}"),
            format!("{JOBS}/{job}/log"),
            format!("{JOBS}/{job}/log/stream"),
        ] {
            refused(
                &app.get(&path).cookie(&ci.dave).send().await,
                StatusCode::NOT_FOUND,
                "not_found",
            );
            refused(
                &app.get(&path).send().await,
                StatusCode::NOT_FOUND,
                "not_found",
            );
        }
        app.repo(&ci.dave, "other", "public").await;
        let reply = app
            .get(&format!("/repos/dave/other/jobs/{job}"))
            .send()
            .await;
        refused(&reply, StatusCode::NOT_FOUND, "not_found");
    }

    async fn frames(body: &mut axum::body::BodyDataStream, until: &str, text: &mut String) {
        tokio::time::timeout(Duration::from_secs(8), async {
            while !text.contains(until) {
                let frame = body.next().await.expect("stream ended early").unwrap();
                text.push_str(&String::from_utf8_lossy(&frame));
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {until:?} in {text:?}"));
    }

    #[sqlx::test]
    async fn the_live_log_replays_from_a_seq_then_follows_until_the_job_ends(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        app.state.hub.start(
            app.state.db.clone(),
            tokio_util::sync::CancellationToken::new(),
        );
        run(&ci, json!({ "branch": "main" })).await;
        let claim = claim(&ci).await;
        let job = claim["job"]["id"].as_i64().unwrap();
        let append = |seq: i32, text: &'static str| {
            app.post(&format!("/runner/jobs/{job}/log"))
                .bearer(&ci.runner)
                .json(json!({ "attempt": 1, "seq": seq, "text": text }))
                .send()
        };
        append(0, "zero\n").await;
        append(1, "one\n").await;
        let request = |after: &str| {
            Request::get(format!("/api/v1{JOBS}/{job}/log/stream{after}"))
                .header("cookie", format!("{COOKIE}={}", ci.carol))
                .body(Body::empty())
                .unwrap()
        };
        let res = app.response(request("?after=0")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        let mut body = res.into_body().into_data_stream();
        let mut text = String::new();
        frames(&mut body, "id: 1\n", &mut text).await;
        assert!(!text.contains("zero"), "{text}");
        assert!(
            text.contains("event: chunk\nid: 1\ndata: {\"seq\":1,\"text\":\"one\\n\"}\n"),
            "{text}"
        );

        append(2, "two\n").await;
        frames(&mut body, "id: 2\n", &mut text).await;
        finish(&ci, &claim, Some(0)).await;
        frames(&mut body, "event: status", &mut text).await;
        assert!(text.contains("data: {\"status\":\"succeeded\"}"), "{text}");
        let rest = tokio::time::timeout(Duration::from_secs(5), body.next())
            .await
            .unwrap();
        assert!(rest.is_none(), "the stream closes after the status");

        let res = app
            .response(
                Request::get(format!("/api/v1{JOBS}/{job}/log/stream?after=0"))
                    .header("cookie", format!("{COOKIE}={}", ci.carol))
                    .header("last-event-id", "1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let replay = String::from_utf8_lossy(&bytes);
        assert!(
            !replay.contains("\"one\\n\"") && replay.contains("\"two\\n\""),
            "{replay}"
        );
        assert!(replay.contains("event: status"), "{replay}");
        let res = app.response(request("?after=-2")).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    fn stream_request(job: i64, cookie: Option<&str>) -> Request<Body> {
        let request = Request::get(format!("/api/v1{JOBS}/{job}/log/stream"));
        match cookie {
            Some(cookie) => request.header("cookie", format!("{COOKIE}={cookie}")),
            None => request,
        }
        .body(Body::empty())
        .unwrap()
    }

    #[sqlx::test]
    async fn anonymous_live_logs_cannot_crowd_out_a_member(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        run(&ci, json!({ "branch": "main" })).await;
        let job = claim(&ci).await["job"]["id"].as_i64().unwrap();
        sqlx::query("update repos set visibility = 'public'")
            .execute(&app.state.db)
            .await
            .unwrap();
        let mut held = Vec::new();
        loop {
            let res = app.response(stream_request(job, None)).await;
            if res.status() != StatusCode::OK {
                assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
                break;
            }
            held.push(res);
        }
        assert_eq!(held.len(), 16, "one address holds 16 live logs");
        let res = app.response(stream_request(job, Some(&ci.carol))).await;
        assert_eq!(res.status(), StatusCode::OK);
        let mine: Vec<_> = futures_util::future::join_all(
            (0..15).map(|_| app.response(stream_request(job, Some(&ci.carol)))),
        )
        .await;
        assert!(mine.iter().all(|res| res.status() == StatusCode::OK));
        let reply = app
            .get(&format!("{JOBS}/{job}/log/stream"))
            .cookie(&ci.carol)
            .send()
            .await;
        refused(&reply, StatusCode::SERVICE_UNAVAILABLE, "too_many_streams");
        drop(held);
        let res = app.response(stream_request(job, None)).await;
        assert_eq!(
            res.status(),
            StatusCode::OK,
            "closed streams free their slots"
        );
    }

    #[sqlx::test]
    async fn an_open_live_log_ends_once_the_viewer_loses_read_access(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        app.state.hub.start(
            app.state.db.clone(),
            tokio_util::sync::CancellationToken::new(),
        );
        run(&ci, json!({ "branch": "main" })).await;
        let job = claim(&ci).await["job"]["id"].as_i64().unwrap();
        let append = |seq: i32, text: &'static str| {
            app.post(&format!("/runner/jobs/{job}/log"))
                .bearer(&ci.runner)
                .json(json!({ "attempt": 1, "seq": seq, "text": text }))
                .send()
        };
        append(0, "before\n").await;
        let res = app.response(stream_request(job, Some(&ci.carol))).await;
        assert_eq!(res.status(), StatusCode::OK);
        let mut body = res.into_body().into_data_stream();
        let mut text = String::new();
        frames(&mut body, "id: 0\n", &mut text).await;

        sqlx::query(
            "delete from collaborators where user_id = (select id from owners where name = 'carol')",
        )
        .execute(&app.state.db)
        .await
        .unwrap();
        append(1, "after: a secret\n").await;
        tokio::time::timeout(Duration::from_secs(8), async {
            while let Some(frame) = body.next().await {
                text.push_str(&String::from_utf8_lossy(&frame.unwrap()));
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the stream stayed open: {text:?}"));
        assert!(!text.contains("after"), "{text}");
    }

    #[sqlx::test]
    async fn badges_show_on_commits_branches_and_the_commit(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        let pipeline = run(&ci, json!({ "branch": "main" })).await;
        let sha = pipeline["commit_sha"].as_str().unwrap();
        let badge = |status: &str| json!({ "id": pipeline["id"], "status": status });
        let commits = app
            .get("/repos/alice/kibotos/commits")
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(commits.json["commits"][0]["pipeline"], badge("queued"));
        let build = claim(&ci).await;
        finish(&ci, &build, Some(0)).await;
        let test = claim(&ci).await;
        finish(&ci, &test, Some(0)).await;
        let commit = app
            .get(&format!("/repos/alice/kibotos/commits/{sha}"))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(commit.json["pipeline"], badge("succeeded"));
        let branches = app
            .get("/repos/alice/kibotos/branches")
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(branches.json["branches"][0]["pipeline"], badge("succeeded"));
        app.commit("alice", "kibotos", "main", &[("more", b"x")]);
        let commits = app
            .get("/repos/alice/kibotos/commits")
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(commits.json["commits"][0]["pipeline"], Value::Null);
        assert_eq!(commits.json["commits"][1]["pipeline"], badge("succeeded"));
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        for (call, body, field) in [(
            app.post("/repos/alice/kibotos/pipelines"),
            json!({ "branch": "main", "sha": "abc" }),
            "sha",
        )] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
