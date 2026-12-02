use axum::body::Body;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use kibotos_core::ci::{self, Claim, Finish, Heartbeat, Lease, LogReceipt, LogRequest};
use kibotos_db::jobs;
use kibotos_git::Sha;
use serde::Deserialize;
use tokio_util::io::ReaderStream;
use utoipa::IntoParams;

use super::{Json, Path, Query};
use crate::app::AppState;
use crate::auth::Runner;
use crate::error::{AppError, ErrorBody};

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AttemptQuery {
    attempt: i32,
}

#[utoipa::path(
    post,
    path = "/runner/claim",
    operation_id = "claim_job",
    tag = "runner",
    security(("runner" = [])),
    responses(
        (status = 200, description = "The oldest queued job, now running on this runner with a 60 s lease; heartbeat every 5 s", body = Claim),
        (status = 204, description = "Nothing is queued"),
        (status = 401, description = "unauthenticated: no runner token, or an unknown one", body = ErrorBody),
    )
)]
pub async fn claim(
    State(state): State<AppState>,
    Runner(runner): Runner,
) -> Result<Response, AppError> {
    let Some(claim) = jobs::claim(&state.db, &runner).await? else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    tracing::info!(
        runner = runner.id,
        job = claim.job.id,
        attempt = claim.job.attempt,
        "job claimed"
    );
    Ok(Json(claim).into_response())
}

#[utoipa::path(
    post,
    path = "/runner/jobs/{id}/heartbeat",
    operation_id = "heartbeat_job",
    tag = "runner",
    security(("runner" = [])),
    params(("id" = i64, Path, description = "Job id")),
    request_body = Heartbeat,
    responses(
        (status = 200, description = "Lease extended by 60 s", body = Lease),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 404, description = "not_found: the job is gone", body = ErrorBody),
        (status = 409, description = "job_canceled: stop the job; lease_lost: another attempt or runner holds it, stop the job", body = ErrorBody),
    )
)]
pub async fn heartbeat(
    State(state): State<AppState>,
    Runner(runner): Runner,
    Path(id): Path<i64>,
    Json(request): Json<Heartbeat>,
) -> Result<Json<Lease>, AppError> {
    let lease_expires_at = jobs::heartbeat(&state.db, &runner, id, request.attempt)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(Lease { lease_expires_at }))
}

#[utoipa::path(
    post,
    path = "/runner/jobs/{id}/log",
    operation_id = "append_job_log",
    tag = "runner",
    security(("runner" = [])),
    params(("id" = i64, Path, description = "Job id")),
    request_body = LogRequest,
    responses(
        (status = 200, description = "Chunk stored at its seq; a seq already stored is a no-op. Past 4 MiB the log ends with a marker line and truncated is true", body = LogReceipt),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 404, description = "not_found: the job is gone", body = ErrorBody),
        (status = 409, description = "job_canceled or lease_lost: stop the job", body = ErrorBody),
        (status = 422, description = "invalid text (over 64 KiB) or seq (negative)", body = ErrorBody),
    )
)]
pub async fn log(
    State(state): State<AppState>,
    Runner(runner): Runner,
    Path(id): Path<i64>,
    Json(request): Json<LogRequest>,
) -> Result<Json<LogReceipt>, AppError> {
    if request.text.len() > ci::MAX_CHUNK {
        return Err(AppError::invalid("text", "text must be at most 64 KiB"));
    }
    if request.seq < 0 {
        return Err(AppError::invalid("seq", "seq must be 0 or more"));
    }
    let text = ci::clean(&request.text);
    let truncated = jobs::append(&state.db, &runner, id, request.attempt, request.seq, &text)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(LogReceipt { truncated }))
}

#[utoipa::path(
    post,
    path = "/runner/jobs/{id}/finish",
    operation_id = "finish_job",
    tag = "runner",
    security(("runner" = [])),
    params(("id" = i64, Path, description = "Job id")),
    request_body = Finish,
    responses(
        (status = 204, description = "Job succeeded (exit code 0) or failed; the jobs that need it are queued or skipped. Repeating it is a no-op"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 404, description = "not_found: the job is gone", body = ErrorBody),
        (status = 409, description = "job_canceled or lease_lost", body = ErrorBody),
    )
)]
pub async fn finish(
    State(state): State<AppState>,
    Runner(runner): Runner,
    Path(id): Path<i64>,
    Json(request): Json<Finish>,
) -> Result<StatusCode, AppError> {
    jobs::finish(&state.db, &runner, id, request.attempt, request.exit_code)
        .await?
        .ok_or(AppError::NotFound)?;
    tracing::info!(runner = runner.id, job = id, attempt = request.attempt, exit_code = ?request.exit_code, "job finished");
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/runner/jobs/{id}/source",
    operation_id = "job_source",
    tag = "runner",
    security(("runner" = [])),
    params(("id" = i64, Path, description = "Job id"), AttemptQuery),
    responses(
        (status = 200, description = "A tar of the pipeline's commit under workspace/, without .git", content_type = "application/x-tar", body = Vec<u8>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 404, description = "not_found: the job, its repository or its commit is gone", body = ErrorBody),
        (status = 409, description = "job_canceled or lease_lost", body = ErrorBody),
    )
)]
pub async fn source(
    State(state): State<AppState>,
    Runner(runner): Runner,
    Path(id): Path<i64>,
    Query(query): Query<AttemptQuery>,
) -> Result<Response, AppError> {
    let found = jobs::source(&state.db, &runner, id, query.attempt)
        .await?
        .ok_or(AppError::NotFound)?;
    let sha = Sha::parse(&found.commit_sha)
        .ok_or_else(|| AppError::internal("a pipeline sha is not a sha"))?;
    let archive = state.repos.archive(&found.owner, &found.name, &sha).await?;
    Ok((
        [(header::CONTENT_TYPE, "application/x-tar")],
        Body::from_stream(ReaderStream::new(archive)),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::pipelines::tests::{CONFIG, PIPELINES, ci, claim, finish, run};
    use super::super::testing::Reply;

    fn refused(reply: &Reply, status: StatusCode, code: &str) {
        assert_eq!((reply.status, reply.code()), (status, code), "{reply:?}");
    }

    #[sqlx::test]
    async fn only_runner_tokens_reach_the_runner_api(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        let user = app.token(&ci.bob, &["repo:write"]).await;
        for bearer in [None, Some(user.as_str()), Some("kbr_unknown")] {
            let mut call = app.post("/runner/claim");
            if let Some(token) = bearer {
                call = call.bearer(token);
            }
            refused(
                &call.send().await,
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
            );
        }
        let reply = app.post("/runner/claim").cookie(&ci.bob).send().await;
        refused(&reply, StatusCode::UNAUTHORIZED, "unauthenticated");
        let reply = app.post("/runner/claim").bearer(&ci.runner).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
    }

    #[sqlx::test]
    async fn a_runner_claims_reads_the_source_logs_and_finishes(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        let pipeline = run(&ci, json!({ "branch": "main" })).await;
        let claim = claim(&ci).await;
        let id = claim["job"]["id"].as_i64().unwrap();
        assert_eq!(claim["job"]["name"], "build");
        assert_eq!(claim["job"]["attempt"], 1);
        assert_eq!(claim["job"]["next_seq"], 0);
        assert_eq!(claim["job"]["timeout_secs"], 1800);
        assert!(
            claim["job"]["script"]
                .as_str()
                .unwrap()
                .starts_with("set -e\n")
        );
        assert_eq!(claim["job"]["env"]["KIBOTOS_REPO"], "alice/kibotos");
        assert_eq!(claim["job"]["env"]["CI"], "true");
        assert_eq!(claim["repo"], "alice/kibotos");
        assert_eq!(claim["pipeline"]["id"], pipeline["id"]);
        assert_eq!(claim["pipeline"]["ref"], "refs/heads/main");
        assert_eq!(claim["pipeline"]["commit_sha"], pipeline["commit_sha"]);
        assert_eq!(claim["pipeline"]["trigger"], "manual");
        assert!(claim["lease_expires_at"].is_string());

        let job = |path: &str| format!("/runner/jobs/{id}/{path}");
        let reply = app
            .post(&job("heartbeat"))
            .bearer(&ci.runner)
            .json(json!({ "attempt": 1 }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert!(reply.json["lease_expires_at"].is_string());
        refused(
            &app.post(&job("heartbeat"))
                .bearer(&ci.runner)
                .json(json!({ "attempt": 2 }))
                .send()
                .await,
            StatusCode::CONFLICT,
            "lease_lost",
        );
        let other = app.runner("two").await;
        refused(
            &app.post(&job("heartbeat"))
                .bearer(&other)
                .json(json!({ "attempt": 1 }))
                .send()
                .await,
            StatusCode::CONFLICT,
            "lease_lost",
        );
        refused(
            &app.post(&format!("/runner/jobs/{}/heartbeat", id + 100))
                .bearer(&ci.runner)
                .json(json!({ "attempt": 1 }))
                .send()
                .await,
            StatusCode::NOT_FOUND,
            "not_found",
        );

        let log = |seq: i64, text: Value| {
            app.post(&job("log"))
                .bearer(&ci.runner)
                .json(json!({ "attempt": 1, "seq": seq, "text": text }))
                .send()
        };
        assert_eq!(
            log(0, json!("$ echo start\nstart\n")).await.json,
            json!({ "truncated": false })
        );
        assert_eq!(
            log(0, json!("again\n")).await.json,
            json!({ "truncated": false })
        );
        let reply = log(1, json!("x".repeat(64 * 1024 + 1))).await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "text")
        );
        let reply = log(-1, json!("x")).await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "seq")
        );
        let reply = log(1, json!(1)).await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "text")
        );

        let res = app
            .response(
                Request::get(format!("/api/v1/runner/jobs/{id}/source?attempt=1"))
                    .header(header::AUTHORIZATION, format!("Bearer {}", ci.runner))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CONTENT_TYPE], "application/x-tar");
        let tar = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            tar.chunks(512)
                .any(|block| block.starts_with(b"workspace/.kibotos-ci.yml\0")),
            "the tar holds the config under workspace/"
        );
        let reply = app
            .get(&format!("/runner/jobs/{id}/source?attempt=2"))
            .bearer(&ci.runner)
            .send()
            .await;
        refused(&reply, StatusCode::CONFLICT, "lease_lost");
        let reply = app
            .get(&format!("/runner/jobs/{id}/source"))
            .bearer(&ci.runner)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);

        finish(&ci, &claim, Some(0)).await;
        finish(&ci, &claim, Some(0)).await;
        let reply = app
            .get(&format!("{PIPELINES}/{}", pipeline["id"]))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(reply.json["status"], "running");
        assert_eq!(reply.json["jobs"][0]["status"], "succeeded");
        assert_eq!(reply.json["jobs"][0]["exit_code"], 0);
        assert_eq!(reply.json["jobs"][1]["status"], "queued");
        refused(
            &app.post(&job("log"))
                .bearer(&ci.runner)
                .json(json!({ "attempt": 1, "seq": 1, "text": "late" }))
                .send()
                .await,
            StatusCode::CONFLICT,
            "lease_lost",
        );

        let test = super::super::pipelines::tests::claim(&ci).await;
        finish(&ci, &test, Some(3)).await;
        let reply = app
            .get(&format!("{PIPELINES}/{}", pipeline["id"]))
            .cookie(&ci.carol)
            .send()
            .await;
        assert_eq!(reply.json["status"], "failed");
        assert_eq!(reply.json["jobs"][1]["exit_code"], 3);
    }

    #[sqlx::test]
    async fn a_canceled_job_tells_its_runner_to_stop(db: PgPool) {
        let ci = ci(db, CONFIG).await;
        let app = &ci.app;
        let pipeline = run(&ci, json!({ "branch": "main" })).await;
        let claim = claim(&ci).await;
        let id = claim["job"]["id"].as_i64().unwrap();
        let reply = app
            .post(&format!("{PIPELINES}/{}/cancel", pipeline["id"]))
            .cookie(&ci.bob)
            .send()
            .await;
        assert_eq!(reply.json["jobs"][0]["status"], "canceled");
        for (path, body) in [
            ("heartbeat", json!({ "attempt": 1 })),
            ("log", json!({ "attempt": 1, "seq": 5, "text": "x" })),
            ("finish", json!({ "attempt": 1, "exit_code": 0 })),
        ] {
            let reply = app
                .post(&format!("/runner/jobs/{id}/{path}"))
                .bearer(&ci.runner)
                .json(body)
                .send()
                .await;
            refused(&reply, StatusCode::CONFLICT, "job_canceled");
        }
        let log = app
            .get(&format!("/repos/alice/kibotos/jobs/{id}/log"))
            .cookie(&ci.bob)
            .send()
            .await;
        assert_eq!(
            log.json["chunks"],
            json!([{ "seq": 0, "text": "kibotos: canceled by bob\n" }])
        );
        assert_eq!(log.json["status"], "canceled");
    }
}
