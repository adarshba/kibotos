use std::collections::{BTreeMap, HashMap};

use kibotos_core::ci::{self, ConfigError, JobSpec, JobStatus, PipelineStatus, Trigger};
use serde::Serialize;
use sqlx::types::Json;
use sqlx::{FromRow, PgConnection, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::jobs::{self, Job};
use crate::webhooks;
use crate::{Error, offset, parse};

pub const PAGE_SIZE: i64 = 50;

macro_rules! summary_columns {
    () => {
        "p.id, p.status, p.ref, case when p.ref like 'refs/heads/%' then substr(p.ref, 12) end as branch,
        pr.number as pull, p.commit_sha, p.trigger, a.name as actor, p.created_at, p.started_at, p.finished_at"
    };
}

macro_rules! summary_from {
    () => {
        " from pipelines p
        left join pull_requests pr on pr.id = p.pr_id
        left join owners a on a.id = p.actor_id"
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct Badge {
    /// The pipeline the status comes from
    pub id: i64,
    pub status: PipelineStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct PipelineSummary {
    pub id: i64,
    #[sqlx(try_from = "String")]
    pub status: PipelineStatus,
    /// Full ref name: refs/heads/<branch> or refs/pull/<n>/head
    #[serde(rename = "ref")]
    #[sqlx(rename = "ref")]
    pub refname: String,
    #[schema(required = true)]
    pub branch: Option<String>,
    /// Pull request number
    #[schema(required = true)]
    pub pull: Option<i64>,
    pub commit_sha: String,
    #[sqlx(try_from = "String")]
    pub trigger: Trigger,
    /// Who pushed, opened or ran it
    #[schema(required = true)]
    pub actor: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub summary: PipelineSummary,
    pub pr_id: Option<i64>,
    pub config_errors: Option<Vec<ConfigError>>,
    pub jobs: Vec<Job>,
}

#[derive(Debug, Clone, Copy)]
pub enum Plan<'a> {
    Jobs(&'a [&'a JobSpec]),
    Invalid(&'a [ConfigError]),
}

#[derive(Debug, Clone, Copy)]
pub struct NewPipeline<'a> {
    pub repo_id: i64,
    pub pr_id: Option<i64>,
    pub refname: &'a str,
    pub commit_sha: &'a str,
    pub trigger: Trigger,
    pub actor_id: Option<i64>,
    pub plan: Plan<'a>,
}

pub async fn create(pool: &PgPool, new: NewPipeline<'_>) -> Result<Option<i64>, Error> {
    let (status, errors) = match new.plan {
        Plan::Jobs(_) => (PipelineStatus::Queued, None),
        Plan::Invalid(errors) => (PipelineStatus::Failed, Some(Json(errors))),
    };
    let mut tx = pool.begin().await?;
    if new.trigger != Trigger::Manual {
        let superseded: Vec<(i64,)> = sqlx::query_as(
            "with old as (
                select id from pipelines
                where repo_id = $1 and ref = $2 and status = 'queued' and commit_sha <> $3
                for update skip locked
            ), canceled as (
                update pipelines set status = 'canceled', finished_at = now()
                where id in (select id from old)
            )
            update jobs set status = 'canceled', finished_at = now()
            where pipeline_id in (select id from old) and status in ('pending', 'queued')
            returning id",
        )
        .bind(new.repo_id)
        .bind(new.refname)
        .bind(new.commit_sha)
        .fetch_all(&mut *tx)
        .await?;
        for (job,) in superseded {
            jobs::notify(&mut tx, job).await?;
        }
    }
    let id: Option<(i64,)> = sqlx::query_as(
        "insert into pipelines
            (repo_id, pr_id, ref, commit_sha, trigger, actor_id, status, config_errors, finished_at)
        values ($1, $2, $3, $4, $5, $6, $7, $8, case when $7 = 'failed' then now() end)
        on conflict (repo_id, ref, commit_sha) where trigger <> 'manual' and status <> 'canceled'
        do nothing
        returning id",
    )
    .bind(new.repo_id)
    .bind(new.pr_id)
    .bind(new.refname)
    .bind(new.commit_sha)
    .bind(new.trigger.as_str())
    .bind(new.actor_id)
    .bind(status.as_str())
    .bind(errors)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id,)) = id else {
        tx.commit().await?;
        return Ok(None);
    };
    if let Plan::Jobs(specs) = new.plan {
        for spec in specs {
            let timeout = i32::try_from(spec.timeout.as_secs()).unwrap_or(i32::MAX);
            sqlx::query(
                "insert into jobs (pipeline_id, name, image, script, needs, env, timeout_secs)
                values ($1, $2, $3, $4, $5, $6, $7)",
            )
            .bind(id)
            .bind(&spec.name)
            .bind(&spec.image)
            .bind(ci::script(&spec.script))
            .bind(&spec.needs)
            .bind(Json(&spec.env))
            .bind(timeout)
            .execute(&mut *tx)
            .await?;
        }
        settle(&mut tx, id).await?;
    }
    tx.commit().await?;
    Ok(Some(id))
}

pub async fn list(
    pool: &PgPool,
    repo_id: i64,
    refname: Option<&str>,
    page: i64,
) -> Result<(Vec<PipelineSummary>, bool), Error> {
    let mut pipelines: Vec<PipelineSummary> = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        summary_from!(),
        " where p.repo_id = $1 and ($2::text is null or p.ref = $2)
        order by p.id desc
        limit $3 offset $4"
    ))
    .bind(repo_id)
    .bind(refname)
    .bind(PAGE_SIZE + 1)
    .bind(offset(page, PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    let size = usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
    let more = pipelines.len() > size;
    pipelines.truncate(size);
    Ok((pipelines, more))
}

#[derive(FromRow)]
struct Row {
    #[sqlx(flatten)]
    summary: PipelineSummary,
    pr_id: Option<i64>,
    config_errors: Option<Json<Vec<ConfigError>>>,
}

pub async fn find(pool: &PgPool, repo_id: i64, id: i64) -> Result<Option<Pipeline>, Error> {
    let row: Option<Row> = sqlx::query_as(concat!(
        "select ",
        summary_columns!(),
        ", p.pr_id, p.config_errors",
        summary_from!(),
        " where p.repo_id = $1 and p.id = $2"
    ))
    .bind(repo_id)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let jobs = jobs::of(&mut *pool.acquire().await?, id).await?;
    Ok(Some(Pipeline {
        summary: row.summary,
        pr_id: row.pr_id,
        config_errors: row.config_errors.map(|errors| errors.0),
        jobs,
    }))
}

pub async fn cancel(pool: &PgPool, repo_id: i64, id: i64, actor: &str) -> Result<bool, Error> {
    let mut tx = pool.begin().await?;
    let status: Option<(String,)> =
        sqlx::query_as("select status from pipelines where id = $1 and repo_id = $2 for update")
            .bind(id)
            .bind(repo_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some((status,)) = status else {
        return Ok(false);
    };
    if parse::<PipelineStatus>("status", &status)?.finished() {
        return Err(Error::Finished);
    }
    let running: Vec<(i64,)> = sqlx::query_as(
        "update jobs set status = 'canceled', lease_expires_at = null, finished_at = now()
        where pipeline_id = $1 and status = 'running'
        returning id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    for (job,) in &running {
        jobs::mark(&mut tx, *job, &format!("kibotos: canceled by {actor}\n")).await?;
    }
    let waiting: Vec<(i64,)> = sqlx::query_as(
        "update jobs set status = 'canceled', finished_at = now()
        where pipeline_id = $1 and status in ('pending', 'queued')
        returning id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    for (job,) in running.into_iter().chain(waiting) {
        jobs::notify(&mut tx, job).await?;
    }
    settle(&mut tx, id).await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn settle(conn: &mut PgConnection, id: i64) -> Result<PipelineStatus, Error> {
    let (was,): (String,) = sqlx::query_as("select status from pipelines where id = $1")
        .bind(id)
        .fetch_one(&mut *conn)
        .await?;
    let was: PipelineStatus = parse("status", &was)?;
    let rows: Vec<(i64, String, String, Vec<String>)> = sqlx::query_as(
        "select id, name, status, needs from jobs where pipeline_id = $1 order by id",
    )
    .bind(id)
    .fetch_all(&mut *conn)
    .await?;
    let position: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(n, row)| (row.1.as_str(), n))
        .collect();
    let mut graph = Vec::with_capacity(rows.len());
    for (_, _, status, needs) in &rows {
        let needs = needs
            .iter()
            .filter_map(|need| position.get(need.as_str()).copied())
            .collect();
        graph.push((parse::<JobStatus>("status", status)?, needs));
    }
    let before: Vec<JobStatus> = graph.iter().map(|state| state.0).collect();
    let status = ci::advance(&mut graph);
    for ((row, was), (now, _)) in rows.iter().zip(before).zip(&graph) {
        if was == *now {
            continue;
        }
        sqlx::query(
            "update jobs set status = $2,
                finished_at = case when $2 in ('skipped', 'canceled') then now() end
            where id = $1",
        )
        .bind(row.0)
        .bind(now.as_str())
        .execute(&mut *conn)
        .await?;
        jobs::notify(&mut *conn, row.0).await?;
    }
    sqlx::query(
        "update pipelines set status = $2,
            started_at = case when $2 = 'queued' then started_at else coalesce(started_at, now()) end,
            finished_at = case when $2 in ('succeeded', 'failed', 'canceled')
                then coalesce(finished_at, now()) end
        where id = $1",
    )
    .bind(id)
    .bind(status.as_str())
    .execute(&mut *conn)
    .await?;
    if !was.finished() && status.finished() {
        webhooks::pipeline(conn, id).await?;
    }
    Ok(status)
}

pub async fn at_commits(
    conn: &mut PgConnection,
    repo_id: i64,
    shas: &[String],
) -> Result<HashMap<String, Badge>, Error> {
    let rows: Vec<(String, i64, String)> = sqlx::query_as(
        "select distinct on (commit_sha, ref) commit_sha, id, status from pipelines
        where repo_id = $1 and commit_sha = any($2)
        order by commit_sha, ref, id desc",
    )
    .bind(repo_id)
    .bind(shas)
    .fetch_all(conn)
    .await?;
    let mut newest: BTreeMap<String, Vec<(i64, PipelineStatus)>> = BTreeMap::new();
    for (sha, id, status) in rows {
        newest
            .entry(sha)
            .or_default()
            .push((id, parse("status", &status)?));
    }
    Ok(newest
        .into_iter()
        .filter_map(|(sha, pipelines)| {
            let statuses: Vec<PipelineStatus> = pipelines.iter().map(|p| p.1).collect();
            let status = ci::combine(&statuses)?;
            let id = pipelines
                .iter()
                .filter(|p| p.1 == status)
                .map(|p| p.0)
                .max()?;
            Some((sha, Badge { id, status }))
        })
        .collect())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use kibotos_core::ci::Only;
    use kibotos_core::{Visibility, ci};

    use super::*;
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::{User, fixture};

    pub(crate) const SHA: &str = "1111111111111111111111111111111111111111";
    pub(crate) const MAIN: &str = "refs/heads/main";

    pub(crate) async fn repo(pool: &PgPool, owner: &User) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name: "kibotos",
                description: "",
                visibility: Visibility::Public,
            },
        )
        .await
        .unwrap()
    }

    pub(crate) fn spec(name: &str, needs: &[&str]) -> JobSpec {
        JobSpec {
            name: name.to_owned(),
            image: "alpine:3.22".to_owned(),
            script: vec!["make".to_owned()],
            needs: needs.iter().map(|need| (*need).to_owned()).collect(),
            only: Only::default(),
            env: [("MODE".to_owned(), "release".to_owned())].into(),
            timeout: Duration::from_mins(20),
        }
    }

    pub(crate) async fn pipeline(
        pool: &PgPool,
        repo: &Repo,
        refname: &str,
        sha: &str,
        trigger: Trigger,
        specs: &[JobSpec],
    ) -> Option<i64> {
        let specs: Vec<&JobSpec> = specs.iter().collect();
        create(
            pool,
            NewPipeline {
                repo_id: repo.id,
                pr_id: None,
                refname,
                commit_sha: sha,
                trigger,
                actor_id: None,
                plan: Plan::Jobs(&specs),
            },
        )
        .await
        .unwrap()
    }

    pub(crate) async fn statuses(
        pool: &PgPool,
        repo: &Repo,
        id: i64,
    ) -> (PipelineStatus, Vec<JobStatus>) {
        let found = find(pool, repo.id, id).await.unwrap().unwrap();
        (
            found.summary.status,
            found.jobs.iter().map(|job| job.status).collect(),
        )
    }

    #[sqlx::test]
    async fn create_queues_the_roots_and_stores_the_jobs(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let id = pipeline(
            &pool,
            &repo,
            MAIN,
            SHA,
            Trigger::Push,
            &[
                spec("build", &[]),
                spec("lint", &[]),
                spec("test", &["build", "lint"]),
            ],
        )
        .await
        .unwrap();
        let found = find(&pool, repo.id, id).await.unwrap().unwrap();
        assert_eq!(found.summary.status, PipelineStatus::Queued);
        assert_eq!(found.summary.branch.as_deref(), Some("main"));
        assert_eq!(found.summary.refname, MAIN);
        assert_eq!(found.summary.started_at, None);
        assert_eq!(found.config_errors, None);
        let jobs: Vec<(&str, JobStatus, u32, &[String])> = found
            .jobs
            .iter()
            .map(|job| {
                (
                    job.name.as_str(),
                    job.status,
                    job.stage,
                    job.needs.as_slice(),
                )
            })
            .collect();
        assert_eq!(
            jobs,
            [
                ("build", JobStatus::Queued, 0, &[][..]),
                ("lint", JobStatus::Queued, 0, &[][..]),
                (
                    "test",
                    JobStatus::Pending,
                    1,
                    &["build".to_owned(), "lint".to_owned()][..]
                ),
            ]
        );
        assert_eq!(found.jobs[0].timeout_secs, 1200);
        let (script, env): (String, Json<BTreeMap<String, String>>) =
            sqlx::query_as("select script, env from jobs where id = $1")
                .bind(found.jobs[0].id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(script, ci::script(&["make".to_owned()]));
        assert_eq!(env.0["MODE"], "release");
    }

    #[sqlx::test]
    async fn config_errors_fail_the_pipeline_without_jobs(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let errors = ci::parse("jobs: {a: {image: x}}\n").unwrap_err();
        let id = create(
            &pool,
            NewPipeline {
                repo_id: repo.id,
                pr_id: None,
                refname: MAIN,
                commit_sha: SHA,
                trigger: Trigger::Push,
                actor_id: Some(alice.id),
                plan: Plan::Invalid(&errors),
            },
        )
        .await
        .unwrap()
        .unwrap();
        let found = find(&pool, repo.id, id).await.unwrap().unwrap();
        assert_eq!(found.summary.status, PipelineStatus::Failed);
        assert!(found.summary.finished_at.is_some());
        assert_eq!(found.summary.actor.as_deref(), Some("alice"));
        assert_eq!(found.config_errors, Some(errors));
        assert_eq!(found.jobs, []);
    }

    #[sqlx::test]
    async fn pushes_dedup_by_ref_and_sha_but_manual_runs_do_not(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let jobs = [spec("build", &[])];
        let first = pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs).await;
        assert!(first.is_some());
        assert_eq!(
            pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs).await,
            None
        );
        assert!(
            pipeline(
                &pool,
                &repo,
                "refs/pull/1/head",
                SHA,
                Trigger::PullRequest,
                &jobs
            )
            .await
            .is_some()
        );
        let manual = pipeline(&pool, &repo, MAIN, SHA, Trigger::Manual, &jobs).await;
        let again = pipeline(&pool, &repo, MAIN, SHA, Trigger::Manual, &jobs).await;
        assert!(manual.is_some() && again.is_some() && manual != again);
    }

    #[sqlx::test]
    async fn a_new_pipeline_cancels_older_queued_ones_on_its_ref(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let jobs = [spec("build", &[]), spec("test", &["build"])];
        let old = pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs)
            .await
            .unwrap();
        let other = pipeline(&pool, &repo, "refs/heads/next", SHA, Trigger::Push, &jobs)
            .await
            .unwrap();
        let new = pipeline(&pool, &repo, MAIN, &"2".repeat(40), Trigger::Push, &jobs)
            .await
            .unwrap();
        assert_eq!(
            statuses(&pool, &repo, old).await,
            (
                PipelineStatus::Canceled,
                vec![JobStatus::Canceled, JobStatus::Canceled]
            )
        );
        assert_eq!(
            statuses(&pool, &repo, other).await.0,
            PipelineStatus::Queued
        );
        assert_eq!(statuses(&pool, &repo, new).await.0, PipelineStatus::Queued);
    }

    #[sqlx::test]
    async fn retrying_an_older_commit_leaves_the_heads_queued_pipeline_alone(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let jobs = [spec("build", &[])];
        let head = "2".repeat(40);
        pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs).await;
        let queued = pipeline(&pool, &repo, MAIN, &head, Trigger::Push, &jobs)
            .await
            .unwrap();
        let retry = pipeline(&pool, &repo, MAIN, SHA, Trigger::Manual, &jobs)
            .await
            .unwrap();
        assert_eq!(
            statuses(&pool, &repo, queued).await.0,
            PipelineStatus::Queued
        );
        assert_eq!(
            statuses(&pool, &repo, retry).await.0,
            PipelineStatus::Queued
        );
    }

    #[sqlx::test]
    async fn a_push_back_to_a_superseded_commit_queues_it_again(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let jobs = [spec("build", &[])];
        let other = "2".repeat(40);
        let first = pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs)
            .await
            .unwrap();
        let moved = pipeline(&pool, &repo, MAIN, &other, Trigger::Push, &jobs)
            .await
            .unwrap();
        let back = pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs)
            .await
            .expect("a pipeline for the head again");
        assert_ne!(back, first);
        assert_eq!(statuses(&pool, &repo, back).await.0, PipelineStatus::Queued);
        assert_eq!(
            statuses(&pool, &repo, moved).await.0,
            PipelineStatus::Canceled,
            "the commit the ref left is not built"
        );
        let mut conn = pool.acquire().await.unwrap();
        let badges = at_commits(&mut conn, repo.id, &[SHA.to_owned()])
            .await
            .unwrap();
        assert_eq!(badges[SHA].id, back);
        assert_eq!(badges[SHA].status, PipelineStatus::Queued);
    }

    #[sqlx::test]
    async fn a_push_back_to_a_built_commit_cancels_the_pipeline_it_left(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let jobs = [spec("build", &[])];
        let other = "2".repeat(40);
        let built = pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs)
            .await
            .unwrap();
        sqlx::query("update pipelines set status = 'succeeded', finished_at = now() where id = $1")
            .bind(built)
            .execute(&pool)
            .await
            .unwrap();
        let moved = pipeline(&pool, &repo, MAIN, &other, Trigger::Push, &jobs)
            .await
            .unwrap();
        assert_eq!(
            pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs).await,
            None
        );
        assert_eq!(
            statuses(&pool, &repo, moved).await.0,
            PipelineStatus::Canceled
        );
    }

    #[sqlx::test]
    async fn list_pages_newest_first_and_filters_by_ref(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let jobs = [spec("build", &[])];
        let mut ids = Vec::new();
        for n in 0..=PAGE_SIZE {
            let sha = format!("{n:040x}");
            ids.push(
                pipeline(&pool, &repo, MAIN, &sha, Trigger::Manual, &jobs)
                    .await
                    .unwrap(),
            );
        }
        let next = pipeline(&pool, &repo, "refs/heads/next", SHA, Trigger::Push, &jobs)
            .await
            .unwrap();
        let (first, more) = list(&pool, repo.id, None, 1).await.unwrap();
        assert!(more);
        assert_eq!(first[0].id, next);
        assert_eq!(first.len(), 50);
        let (second, more) = list(&pool, repo.id, None, 2).await.unwrap();
        assert!(!more);
        assert_eq!(
            second.iter().map(|p| p.id).collect::<Vec<_>>(),
            [ids[1], ids[0]]
        );
        let (only, _) = list(&pool, repo.id, Some("refs/heads/next"), 1)
            .await
            .unwrap();
        assert_eq!(only.iter().map(|p| p.id).collect::<Vec<_>>(), [next]);
        assert_eq!(list(&pool, repo.id + 1, None, 1).await.unwrap().0, []);
    }

    #[sqlx::test]
    async fn cancel_stops_every_unfinished_job_and_refuses_twice(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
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
        assert!(!cancel(&pool, repo.id + 1, id, "alice").await.unwrap());
        assert!(cancel(&pool, repo.id, id, "alice").await.unwrap());
        assert_eq!(
            statuses(&pool, &repo, id).await,
            (
                PipelineStatus::Canceled,
                vec![JobStatus::Canceled, JobStatus::Canceled]
            )
        );
        let err = cancel(&pool, repo.id, id, "alice").await.unwrap_err();
        assert!(matches!(err, Error::Finished), "{err:?}");
        assert!(!cancel(&pool, repo.id, id + 100, "alice").await.unwrap());
    }

    #[sqlx::test]
    async fn badges_combine_the_newest_pipeline_on_each_ref(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
        let jobs = [spec("build", &[])];
        let set = |id: i64, status: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "update pipelines set status = $2,
                        finished_at = case when $2 in ('succeeded', 'failed', 'canceled') then now() end
                    where id = $1",
                )
                .bind(id)
                .bind(status)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        let main = pipeline(&pool, &repo, MAIN, SHA, Trigger::Push, &jobs)
            .await
            .unwrap();
        let pull = pipeline(
            &pool,
            &repo,
            "refs/pull/1/head",
            SHA,
            Trigger::PullRequest,
            &jobs,
        )
        .await
        .unwrap();
        set(main, "failed").await;
        set(pull, "succeeded").await;
        let mut conn = pool.acquire().await.unwrap();
        let other = "2".repeat(40);
        let badges = at_commits(&mut conn, repo.id, &[SHA.to_owned(), other.clone()])
            .await
            .unwrap();
        assert_eq!(badges.len(), 1);
        assert_eq!(
            badges[SHA],
            Badge {
                id: main,
                status: PipelineStatus::Failed
            }
        );

        let retry = pipeline(&pool, &repo, MAIN, SHA, Trigger::Manual, &jobs)
            .await
            .unwrap();
        set(retry, "succeeded").await;
        let badges = at_commits(&mut conn, repo.id, &[SHA.to_owned()])
            .await
            .unwrap();
        assert_eq!(
            badges[SHA],
            Badge {
                id: retry,
                status: PipelineStatus::Succeeded
            }
        );
        assert_eq!(
            at_commits(&mut conn, repo.id + 1, &[SHA.to_owned()])
                .await
                .unwrap()
                .len(),
            0
        );
    }

    #[sqlx::test]
    async fn pipelines_go_with_their_repo(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let repo = repo(&pool, &alice).await;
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
        sqlx::query("delete from repos where id = $1")
            .bind(repo.id)
            .execute(&pool)
            .await
            .unwrap();
        let (left,): (i64,) =
            sqlx::query_as("select (select count(*) from pipelines) + (select count(*) from jobs)")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(left, 0);
    }
}
