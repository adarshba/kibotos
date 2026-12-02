use std::collections::{BTreeMap, HashMap};

use kibotos_core::ci::{self, Claim, ClaimedJob, ClaimedPipeline, JobStatus, Trigger};
use serde::Serialize;
use sqlx::types::Json;
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::pipelines::settle;
use crate::runners::Agent;
use crate::{Error, parse};

pub const CHANNEL: &str = "kibotos_jobs";
pub const LOG_CAP: i32 = 4 * 1024 * 1024;
const ATTEMPTS: i32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Job {
    pub id: i64,
    pub pipeline_id: i64,
    pub name: String,
    #[sqlx(try_from = "String")]
    pub status: JobStatus,
    pub image: String,
    pub needs: Vec<String>,
    /// Longest chain of needs before it, from 0; jobs in one stage can run together
    #[sqlx(skip)]
    pub stage: u32,
    /// Name of the runner that ran or runs it
    #[schema(required = true)]
    pub runner: Option<String>,
    /// 0 until claimed; 2 after a runner was lost once
    pub attempt: i32,
    #[schema(required = true)]
    pub exit_code: Option<i32>,
    pub timeout_secs: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct LogChunk {
    pub seq: i32,
    #[sqlx(rename = "chunk")]
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub owner: String,
    pub name: String,
    pub commit_sha: String,
}

pub(crate) async fn of(conn: &mut PgConnection, pipeline_id: i64) -> Result<Vec<Job>, Error> {
    let mut jobs: Vec<Job> = sqlx::query_as(
        "select id, pipeline_id, name, status, image, needs, runner, attempt, exit_code,
            timeout_secs, started_at, finished_at
        from jobs where pipeline_id = $1 order by id",
    )
    .bind(pipeline_id)
    .fetch_all(conn)
    .await?;
    let position: HashMap<&str, usize> = jobs
        .iter()
        .enumerate()
        .map(|(n, job)| (job.name.as_str(), n))
        .collect();
    let needs: Vec<Vec<usize>> = jobs
        .iter()
        .map(|job| {
            job.needs
                .iter()
                .filter_map(|need| position.get(need.as_str()).copied())
                .collect()
        })
        .collect();
    for (job, stage) in jobs.iter_mut().zip(ci::stages(&needs)) {
        job.stage = stage;
    }
    Ok(jobs)
}

pub async fn find(pool: &PgPool, repo_id: i64, id: i64) -> Result<Option<Job>, Error> {
    let pipeline: Option<(i64,)> = sqlx::query_as(
        "select j.pipeline_id from jobs j join pipelines p on p.id = j.pipeline_id
        where j.id = $1 and p.repo_id = $2",
    )
    .bind(id)
    .bind(repo_id)
    .fetch_optional(pool)
    .await?;
    let Some((pipeline,)) = pipeline else {
        return Ok(None);
    };
    let jobs = of(&mut *pool.acquire().await?, pipeline).await?;
    Ok(jobs.into_iter().find(|job| job.id == id))
}

pub async fn status(pool: &PgPool, id: i64) -> Result<Option<JobStatus>, Error> {
    let status: Option<(String,)> = sqlx::query_as("select status from jobs where id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    Ok(status
        .map(|(status,)| parse("status", &status))
        .transpose()?)
}

pub async fn log(
    pool: &PgPool,
    id: i64,
    after: i32,
    limit: i64,
) -> Result<(Vec<LogChunk>, bool), Error> {
    let mut chunks: Vec<LogChunk> = sqlx::query_as(
        "select seq, chunk from job_logs where job_id = $1 and seq > $2 order by seq limit $3",
    )
    .bind(id)
    .bind(after)
    .bind(limit + 1)
    .fetch_all(pool)
    .await?;
    let more = i64::try_from(chunks.len()).unwrap_or(i64::MAX) > limit;
    chunks.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok((chunks, more))
}

pub(crate) async fn notify(conn: &mut PgConnection, id: i64) -> Result<(), Error> {
    sqlx::query("select pg_notify($1, $2)")
        .bind(CHANNEL)
        .bind(id.to_string())
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn mark(conn: &mut PgConnection, id: i64, line: &str) -> Result<(), Error> {
    sqlx::query(
        "with next as (
            select coalesce(max(seq) + 1, 0) as seq from job_logs where job_id = $1
        ), bytes as (
            update jobs set log_bytes = log_bytes + octet_length($2) where id = $1
        )
        insert into job_logs (job_id, seq, chunk) select $1, seq, $2 from next",
    )
    .bind(id)
    .bind(line)
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(FromRow)]
struct Held {
    status: String,
    attempt: i32,
    runner_id: Option<i64>,
    log_bytes: i32,
}

fn admit(held: &Held, runner: &Agent, attempt: i32) -> Result<JobStatus, Error> {
    let status: JobStatus = parse("status", &held.status)?;
    let ours = held.attempt == attempt && held.runner_id == Some(runner.id);
    match status {
        JobStatus::Canceled if ours => Err(Error::JobCanceled),
        JobStatus::Running | JobStatus::Succeeded | JobStatus::Failed if ours => Ok(status),
        _ => Err(Error::LeaseLost),
    }
}

async fn hold(
    conn: &mut PgConnection,
    runner: &Agent,
    id: i64,
    attempt: i32,
) -> Result<Option<(JobStatus, Held)>, Error> {
    let held: Option<Held> = sqlx::query_as(
        "select status, attempt, runner_id, log_bytes from jobs where id = $1 for update",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?;
    held.map(|held| Ok((admit(&held, runner, attempt)?, held)))
        .transpose()
}

fn running(status: JobStatus) -> Result<(), Error> {
    if status == JobStatus::Running {
        Ok(())
    } else {
        Err(Error::LeaseLost)
    }
}

#[derive(FromRow)]
struct ClaimRow {
    id: i64,
    attempt: i32,
    name: String,
    image: String,
    script: String,
    env: Json<BTreeMap<String, String>>,
    timeout_secs: i32,
    next_seq: i32,
    lease_expires_at: OffsetDateTime,
    repo: String,
    pipeline_id: i64,
    #[sqlx(rename = "ref")]
    refname: String,
    commit_sha: String,
    #[sqlx(try_from = "String")]
    trigger: Trigger,
    pull: Option<i64>,
}

pub async fn claim(pool: &PgPool, runner: &Agent) -> Result<Option<Claim>, Error> {
    reap(pool).await?;
    let (mut tx, id, pipeline) = loop {
        let mut tx = pool.begin().await?;
        let next: Option<(i64, i64)> = sqlx::query_as(
            "select j.id, j.pipeline_id from jobs j join pipelines p on p.id = j.pipeline_id
            where j.status = 'queued'
            order by j.id
            limit 1
            for update of p skip locked",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, pipeline)) = next else {
            return Ok(None);
        };
        // Locking the pipeline row re-checks only that row, not `j.status`, so another runner
        // may have claimed the job since this statement's snapshot.
        let claimed = sqlx::query(
            "update jobs set status = 'running', attempt = attempt + 1,
                lease_expires_at = now() + interval '60 seconds', runner = $2, runner_id = $3,
                started_at = now(), exit_code = null
            where id = $1 and status = 'queued'",
        )
        .bind(id)
        .bind(&runner.name)
        .bind(runner.id)
        .execute(&mut *tx)
        .await?;
        if claimed.rows_affected() == 1 {
            break (tx, id, pipeline);
        }
    };
    notify(&mut tx, id).await?;
    settle(&mut tx, pipeline).await?;
    let row: ClaimRow = sqlx::query_as(
        "select j.id, j.attempt, j.name, j.image, j.script, j.env, j.timeout_secs, j.lease_expires_at,
            (select coalesce(max(l.seq) + 1, 0) from job_logs l where l.job_id = j.id) as next_seq,
            o.name || '/' || r.name as repo, p.id as pipeline_id, p.ref, p.commit_sha, p.trigger,
            pr.number as pull
        from jobs j
        join pipelines p on p.id = j.pipeline_id
        join repos r on r.id = p.repo_id
        join owners o on o.id = r.owner_id
        left join pull_requests pr on pr.id = p.pr_id
        where j.id = $1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut env = row.env.0;
    env.extend([
        ("CI".to_owned(), "true".to_owned()),
        ("KIBOTOS_REPO".to_owned(), row.repo.clone()),
        ("KIBOTOS_REF".to_owned(), row.refname.clone()),
        ("KIBOTOS_SHA".to_owned(), row.commit_sha.clone()),
        ("KIBOTOS_PIPELINE".to_owned(), row.pipeline_id.to_string()),
        ("KIBOTOS_JOB".to_owned(), row.name.clone()),
        (
            "KIBOTOS_PULL".to_owned(),
            row.pull.map_or_default(|n| n.to_string()),
        ),
    ]);
    Ok(Some(Claim {
        job: ClaimedJob {
            id: row.id,
            attempt: row.attempt,
            name: row.name,
            image: row.image,
            script: row.script,
            env,
            timeout_secs: row.timeout_secs,
            next_seq: row.next_seq,
        },
        repo: row.repo,
        pipeline: ClaimedPipeline {
            id: row.pipeline_id,
            refname: row.refname,
            commit_sha: row.commit_sha,
            trigger: row.trigger,
            pull: row.pull,
        },
        lease_expires_at: row.lease_expires_at,
    }))
}

pub async fn heartbeat(
    pool: &PgPool,
    runner: &Agent,
    id: i64,
    attempt: i32,
) -> Result<Option<OffsetDateTime>, Error> {
    let mut tx = pool.begin().await?;
    let Some((status, _)) = hold(&mut tx, runner, id, attempt).await? else {
        return Ok(None);
    };
    running(status)?;
    let (lease,): (OffsetDateTime,) = sqlx::query_as(
        "update jobs set lease_expires_at = now() + interval '60 seconds' where id = $1
        returning lease_expires_at",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(lease))
}

pub async fn append(
    pool: &PgPool,
    runner: &Agent,
    id: i64,
    attempt: i32,
    seq: i32,
    text: &str,
) -> Result<Option<bool>, Error> {
    let mut tx = pool.begin().await?;
    let Some((status, held)) = hold(&mut tx, runner, id, attempt).await? else {
        return Ok(None);
    };
    running(status)?;
    if held.log_bytes >= LOG_CAP {
        return Ok(Some(true));
    }
    let room = usize::try_from(LOG_CAP - held.log_bytes).unwrap_or_default();
    let truncated = text.len() > room;
    let chunk = if truncated {
        let cut = (0..=room)
            .rev()
            .find(|&at| text.is_char_boundary(at))
            .unwrap_or_default();
        format!("{}\nkibotos: log truncated at 4 MiB\n", &text[..cut])
    } else {
        text.to_owned()
    };
    let inserted = sqlx::query(
        "insert into job_logs (job_id, seq, chunk) values ($1, $2, $3)
        on conflict (job_id, seq) do nothing",
    )
    .bind(id)
    .bind(seq)
    .bind(&chunk)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Ok(Some(false));
    }
    let bytes = if truncated {
        LOG_CAP
    } else {
        held.log_bytes + i32::try_from(chunk.len()).unwrap_or(LOG_CAP)
    };
    sqlx::query("update jobs set log_bytes = $2 where id = $1")
        .bind(id)
        .bind(bytes)
        .execute(&mut *tx)
        .await?;
    notify(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Some(truncated))
}

pub async fn finish(
    pool: &PgPool,
    runner: &Agent,
    id: i64,
    attempt: i32,
    exit_code: Option<i32>,
) -> Result<Option<()>, Error> {
    let mut tx = pool.begin().await?;
    let pipeline: Option<(i64,)> = sqlx::query_as("select pipeline_id from jobs where id = $1")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((pipeline,)) = pipeline else {
        return Ok(None);
    };
    sqlx::query("select 1 from pipelines where id = $1 for update")
        .bind(pipeline)
        .execute(&mut *tx)
        .await?;
    let Some((status, _)) = hold(&mut tx, runner, id, attempt).await? else {
        return Ok(None);
    };
    if status != JobStatus::Running {
        return Ok(Some(()));
    }
    let status = if exit_code == Some(0) {
        JobStatus::Succeeded
    } else {
        JobStatus::Failed
    };
    sqlx::query(
        "update jobs set status = $2, exit_code = $3, finished_at = now(), lease_expires_at = null
        where id = $1",
    )
    .bind(id)
    .bind(status.as_str())
    .bind(exit_code)
    .execute(&mut *tx)
    .await?;
    notify(&mut tx, id).await?;
    settle(&mut tx, pipeline).await?;
    tx.commit().await?;
    Ok(Some(()))
}

pub async fn source(
    pool: &PgPool,
    runner: &Agent,
    id: i64,
    attempt: i32,
) -> Result<Option<Source>, Error> {
    #[derive(FromRow)]
    struct Row {
        #[sqlx(flatten)]
        held: Held,
        owner: String,
        name: String,
        commit_sha: String,
    }
    let row: Option<Row> = sqlx::query_as(
        "select j.status, j.attempt, j.runner_id, j.log_bytes, o.name as owner, r.name, p.commit_sha
        from jobs j
        join pipelines p on p.id = j.pipeline_id
        join repos r on r.id = p.repo_id
        join owners o on o.id = r.owner_id
        where j.id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    running(admit(&row.held, runner, attempt)?)?;
    Ok(Some(Source {
        owner: row.owner,
        name: row.name,
        commit_sha: row.commit_sha,
    }))
}

pub async fn reap(pool: &PgPool) -> Result<usize, Error> {
    let expired: Vec<(i64, i64)> = sqlx::query_as(
        "select id, pipeline_id from jobs
        where status = 'running' and lease_expires_at < now()
        order by id",
    )
    .fetch_all(pool)
    .await?;
    let mut reaped = 0;
    for (id, pipeline) in expired {
        let mut tx = pool.begin().await?;
        let locked: Option<(i64,)> =
            sqlx::query_as("select id from pipelines where id = $1 for update skip locked")
                .bind(pipeline)
                .fetch_optional(&mut *tx)
                .await?;
        if locked.is_none() {
            continue;
        }
        let attempt: Option<(i32,)> = sqlx::query_as(
            "select attempt from jobs
            where id = $1 and status = 'running' and lease_expires_at < now()
            for update",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((attempt,)) = attempt else {
            continue;
        };
        if attempt < ATTEMPTS {
            sqlx::query(
                "update jobs set status = 'queued', lease_expires_at = null, runner = null,
                    runner_id = null
                where id = $1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            mark(
                &mut tx,
                id,
                "kibotos: the runner stopped answering; the job is queued again\n",
            )
            .await?;
        } else {
            sqlx::query(
                "update jobs set status = 'failed', lease_expires_at = null, finished_at = now()
                where id = $1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            mark(
                &mut tx,
                id,
                "kibotos: the runner stopped answering again; the job failed\n",
            )
            .await?;
        }
        notify(&mut tx, id).await?;
        settle(&mut tx, pipeline).await?;
        tx.commit().await?;
        reaped += 1;
    }
    Ok(reaped)
}

#[cfg(test)]
mod tests {
    use kibotos_core::ci::PipelineStatus;

    use super::*;
    use crate::pipelines;
    use crate::pipelines::tests::{MAIN, SHA, pipeline, repo, spec, statuses};
    use crate::runners;
    use crate::users::fixture;

    async fn agent(pool: &PgPool, name: &str) -> Agent {
        let runner = runners::create(pool, name, name.as_bytes(), None)
            .await
            .unwrap();
        Agent {
            id: runner.id,
            name: runner.name,
        }
    }

    async fn expire(pool: &PgPool, id: i64) {
        sqlx::query("update jobs set lease_expires_at = now() - interval '1 second' where id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn chunks(pool: &PgPool, id: i64) -> Vec<String> {
        log(pool, id, -1, 1000)
            .await
            .unwrap()
            .0
            .into_iter()
            .map(|chunk| chunk.text)
            .collect()
    }

    #[sqlx::test]
    async fn claim_hands_out_queued_jobs_with_their_environment(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        assert_eq!(claim(&pool, &one).await.unwrap(), None);
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[]), spec("test", &["build"])],
        )
        .await
        .unwrap();
        let claim = claim(&pool, &one).await.unwrap().unwrap();
        assert_eq!(claim.job.name, "build");
        assert_eq!(claim.job.attempt, 1);
        assert_eq!(claim.job.next_seq, 0);
        assert_eq!(claim.job.timeout_secs, 1200);
        assert_eq!(claim.repo, "alice/kibotos");
        assert_eq!(claim.pipeline.id, id);
        assert_eq!(claim.pipeline.refname, MAIN);
        assert_eq!(claim.job.env["MODE"], "release");
        assert_eq!(claim.job.env["CI"], "true");
        assert_eq!(claim.job.env["KIBOTOS_SHA"], SHA);
        assert_eq!(claim.job.env["KIBOTOS_JOB"], "build");
        assert_eq!(claim.job.env["KIBOTOS_PULL"], "");
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (
                PipelineStatus::Running,
                vec![JobStatus::Running, JobStatus::Pending]
            )
        );
        assert_eq!(
            super::claim(&pool, &one).await.unwrap(),
            None,
            "test waits for build"
        );
        let job = find(&pool, repo.id, claim.job.id).await.unwrap().unwrap();
        assert_eq!(job.runner.as_deref(), Some("one"));
        assert!(job.started_at.is_some());
    }

    #[sqlx::test]
    async fn concurrent_claims_never_share_a_job(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        for n in 0..4 {
            let jobs: Vec<_> = (0..3).map(|j| spec(&format!("j{j}"), &[])).collect();
            pipeline(
                &pool,
                &repo,
                &format!("refs/heads/b{n}"),
                SHA,
                Trigger::Push,
                &jobs,
            )
            .await
            .unwrap();
        }
        let one = agent(&pool, "one").await;
        let two = agent(&pool, "two").await;
        let mut claimed = Vec::new();
        for _ in 0..8 {
            let (a, b) = tokio::join!(claim(&pool, &one), claim(&pool, &two));
            claimed.extend(
                [a.unwrap(), b.unwrap()]
                    .into_iter()
                    .flatten()
                    .map(|c| c.job.id),
            );
        }
        let mut unique = claimed.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), claimed.len(), "{claimed:?}");
        assert!(claimed.len() >= 8, "{claimed:?}");
    }

    #[sqlx::test]
    async fn finish_settles_the_pipeline_and_repeats_are_no_ops(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[]), spec("test", &["build"])],
        )
        .await
        .unwrap();
        let build = claim(&pool, &one).await.unwrap().unwrap().job;
        finish(&pool, &one, build.id, 1, Some(0))
            .await
            .unwrap()
            .unwrap();
        finish(&pool, &one, build.id, 1, Some(1))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (
                PipelineStatus::Running,
                vec![JobStatus::Succeeded, JobStatus::Queued]
            )
        );
        let test = claim(&pool, &one).await.unwrap().unwrap().job;
        finish(&pool, &one, test.id, 1, Some(2))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (
                PipelineStatus::Failed,
                vec![JobStatus::Succeeded, JobStatus::Failed]
            )
        );
        let job = find(&pool, repo.id, test.id).await.unwrap().unwrap();
        assert_eq!(job.exit_code, Some(2));
        assert!(job.finished_at.is_some());
        let found = pipelines::find(&pool, repo.id, id).await.unwrap().unwrap();
        assert!(found.summary.finished_at.is_some());
        assert_eq!(
            finish(&pool, &one, test.id + 100, 1, Some(0))
                .await
                .unwrap(),
            None
        );
    }

    #[sqlx::test]
    async fn a_failure_skips_the_jobs_that_need_it(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[]), spec("test", &["build"])],
        )
        .await
        .unwrap();
        let build = claim(&pool, &one).await.unwrap().unwrap().job;
        finish(&pool, &one, build.id, 1, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (
                PipelineStatus::Failed,
                vec![JobStatus::Failed, JobStatus::Skipped]
            )
        );
    }

    #[sqlx::test]
    async fn calls_from_another_runner_or_attempt_lose_the_lease(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        let two = agent(&pool, "two").await;
        pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[])],
        )
        .await
        .unwrap();
        let job = claim(&pool, &one).await.unwrap().unwrap().job;
        assert!(heartbeat(&pool, &one, job.id, 1).await.unwrap().is_some());
        for (runner, attempt) in [(&two, 1), (&one, 2)] {
            let err = heartbeat(&pool, runner, job.id, attempt).await.unwrap_err();
            assert!(matches!(err, Error::LeaseLost), "{err:?}");
            let err = append(&pool, runner, job.id, attempt, 0, "x")
                .await
                .unwrap_err();
            assert!(matches!(err, Error::LeaseLost), "{err:?}");
            let err = finish(&pool, runner, job.id, attempt, Some(0))
                .await
                .unwrap_err();
            assert!(matches!(err, Error::LeaseLost), "{err:?}");
            let err = source(&pool, runner, job.id, attempt).await.unwrap_err();
            assert!(matches!(err, Error::LeaseLost), "{err:?}");
        }
        assert_eq!(heartbeat(&pool, &one, job.id + 100, 1).await.unwrap(), None);
        let found = source(&pool, &one, job.id, 1).await.unwrap().unwrap();
        assert_eq!(
            found,
            Source {
                owner: "alice".into(),
                name: "kibotos".into(),
                commit_sha: SHA.into()
            }
        );
    }

    #[sqlx::test]
    async fn an_expired_lease_requeues_once_then_fails(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        let two = agent(&pool, "two").await;
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[])],
        )
        .await
        .unwrap();
        let first = claim(&pool, &one).await.unwrap().unwrap().job;
        append(&pool, &one, first.id, 1, 0, "start\n")
            .await
            .unwrap();
        expire(&pool, first.id).await;
        assert_eq!(reap(&pool).await.unwrap(), 1);
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (PipelineStatus::Queued, vec![JobStatus::Queued])
        );
        let err = heartbeat(&pool, &one, first.id, 1).await.unwrap_err();
        assert!(matches!(err, Error::LeaseLost), "{err:?}");

        let second = claim(&pool, &two).await.unwrap().unwrap().job;
        assert_eq!(
            (second.id, second.attempt, second.next_seq),
            (first.id, 2, 2)
        );
        expire(&pool, second.id).await;
        assert!(
            claim(&pool, &one).await.unwrap().is_none(),
            "claim reaps first"
        );
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (PipelineStatus::Failed, vec![JobStatus::Failed])
        );
        assert_eq!(
            chunks(&pool, first.id).await,
            [
                "start\n",
                "kibotos: the runner stopped answering; the job is queued again\n",
                "kibotos: the runner stopped answering again; the job failed\n"
            ]
        );
    }

    #[sqlx::test]
    async fn deleting_a_runner_expires_its_leases(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[])],
        )
        .await
        .unwrap();
        claim(&pool, &one).await.unwrap().unwrap();
        assert!(runners::delete(&pool, one.id).await.unwrap());
        assert_eq!(reap(&pool).await.unwrap(), 1);
        assert_eq!(statuses(&pool, &repo, id).await.1, [JobStatus::Queued]);
    }

    #[sqlx::test]
    async fn appends_are_idempotent_by_seq_and_capped_at_4_mib(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[])],
        )
        .await
        .unwrap();
        let job = claim(&pool, &one).await.unwrap().unwrap().job;
        assert_eq!(
            append(&pool, &one, job.id, 1, 0, "a\n").await.unwrap(),
            Some(false)
        );
        assert_eq!(
            append(&pool, &one, job.id, 1, 0, "again\n").await.unwrap(),
            Some(false)
        );
        assert_eq!(chunks(&pool, job.id).await, ["a\n"]);

        let big = "é".repeat(1024 * 1024);
        let mut truncated = Vec::new();
        for seq in 1..=4 {
            truncated.push(
                append(&pool, &one, job.id, 1, seq, &big)
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }
        assert_eq!(truncated, [false, true, true, true]);
        let all = chunks(&pool, job.id).await;
        assert_eq!(all.len(), 3);
        assert!(all[2].ends_with("\nkibotos: log truncated at 4 MiB\n"));
        let total: usize = all.iter().map(String::len).sum();
        assert!(total <= 4 * 1024 * 1024 + 40, "{total}");
        assert_eq!(
            all.iter()
                .filter(|chunk| chunk.contains("log truncated"))
                .count(),
            1
        );
        assert_eq!(
            append(&pool, &one, job.id + 100, 1, 0, "x").await.unwrap(),
            None
        );
    }

    #[sqlx::test]
    async fn log_pages_after_a_seq(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[])],
        )
        .await
        .unwrap();
        let job = claim(&pool, &one).await.unwrap().unwrap().job;
        for seq in 0..5 {
            append(&pool, &one, job.id, 1, seq, &format!("{seq}\n"))
                .await
                .unwrap();
        }
        let (page, more) = log(&pool, job.id, 1, 2).await.unwrap();
        assert!(more);
        assert_eq!(
            page,
            [
                LogChunk {
                    seq: 2,
                    text: "2\n".into()
                },
                LogChunk {
                    seq: 3,
                    text: "3\n".into()
                }
            ]
        );
        let (rest, more) = log(&pool, job.id, 3, 2).await.unwrap();
        assert!(!more);
        assert_eq!(rest.len(), 1);
    }

    #[sqlx::test]
    async fn cancel_against_a_running_job_marks_it_and_fences_the_runner(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[]), spec("test", &["build"])],
        )
        .await
        .unwrap();
        let job = claim(&pool, &one).await.unwrap().unwrap().job;
        append(&pool, &one, job.id, 1, 0, "start\n").await.unwrap();
        assert!(
            pipelines::cancel(&pool, repo.id, id, "alice")
                .await
                .unwrap()
        );
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (
                PipelineStatus::Canceled,
                vec![JobStatus::Canceled, JobStatus::Canceled]
            )
        );
        assert_eq!(
            chunks(&pool, job.id).await,
            ["start\n", "kibotos: canceled by alice\n"]
        );
        let err = heartbeat(&pool, &one, job.id, 1).await.unwrap_err();
        assert!(matches!(err, Error::JobCanceled), "{err:?}");
        let err = append(&pool, &one, job.id, 1, 1, "late\n")
            .await
            .unwrap_err();
        assert!(matches!(err, Error::JobCanceled), "{err:?}");
        let err = finish(&pool, &one, job.id, 1, Some(0)).await.unwrap_err();
        assert!(matches!(err, Error::JobCanceled), "{err:?}");
        assert_eq!(reap(&pool).await.unwrap(), 0);
    }

    #[sqlx::test]
    async fn job_rows_cascade_with_their_pipeline_and_logs(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let one = agent(&pool, "one").await;
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[spec("build", &[])],
        )
        .await
        .unwrap();
        let job = claim(&pool, &one).await.unwrap().unwrap().job;
        append(&pool, &one, job.id, 1, 0, "x\n").await.unwrap();
        runners::delete(&pool, one.id).await.unwrap();
        let found = find(&pool, repo.id, job.id).await.unwrap().unwrap();
        assert_eq!(
            found.runner.as_deref(),
            Some("one"),
            "the name outlives the runner"
        );
        sqlx::query("delete from pipelines where id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let (left,): (i64,) =
            sqlx::query_as("select (select count(*) from jobs) + (select count(*) from job_logs)")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(left, 0);
        assert_eq!(find(&pool, repo.id, job.id).await.unwrap(), None);
    }
}
