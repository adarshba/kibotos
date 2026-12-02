pub mod branch_permissions;
pub mod default_reviewers;
pub mod imports;
pub mod issues;
pub mod jobs;
pub mod labels;
pub mod orgs;
pub mod pipelines;
pub mod pulls;
pub mod repos;
pub mod reviews;
pub mod runners;
pub mod search;
pub mod sessions;
pub mod ssh_keys;
pub mod teams;
pub mod tokens;
pub mod users;
pub mod webhooks;

use std::str::FromStr;
use std::time::Duration;

use kibotos_core::Matcher;
use serde::{Deserialize, Deserializer};
use sqlx::PgPool;
use sqlx::migrate::{MigrateError, Migrator};
use sqlx::postgres::PgPoolOptions;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("username is taken")]
    UsernameTaken,
    #[error("email is taken")]
    EmailTaken,
    #[error("a token with this name exists")]
    TokenNameTaken,
    #[error("key is already in use")]
    KeyTaken,
    #[error("repository exists")]
    RepoExists,
    #[error("a label with this name exists")]
    LabelTaken,
    #[error("a milestone with this title exists")]
    MilestoneTaken,
    #[error("an open pull request from this source to this target exists")]
    PullExists,
    #[error("this restriction already exists")]
    RestrictionExists,
    #[error("a runner with this name exists")]
    RunnerExists,
    #[error("the pipeline has finished")]
    Finished,
    #[error("the pipeline has not finished")]
    NotFinished,
    #[error("the job's lease was lost; another attempt or runner holds it")]
    LeaseLost,
    #[error("the job was canceled")]
    JobCanceled,
    #[error("this name is taken by a user or an organization")]
    NameTaken,
    #[error("an organization needs at least one owner")]
    LastOwner,
    #[error("a team with this name exists")]
    TeamExists,
    #[error("the webhook is disabled; activate it first")]
    HookDisabled,
    #[error("an import of this project from this server is already running")]
    ImportRunning,
    #[error("the import is not running")]
    NotRunning,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] MigrateError),
}

static MIGRATOR: Migrator = sqlx::migrate!();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    Current,
    Behind { pending: usize },
    Ahead { newest: i64 },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Edit<T> {
    #[default]
    Keep,
    Clear,
    Set(T),
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Edit<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(|value| value.map_or(Edit::Clear, Edit::Set))
    }
}

pub async fn connect(url: &str) -> Result<PgPool, Error> {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(5))
        .connect(url)
        .await?;
    Ok(pool)
}

pub async fn migrate(pool: &PgPool) -> Result<(), Error> {
    let mut migrator = sqlx::migrate!();
    migrator.set_ignore_missing(true);
    migrator.run(pool).await?;
    Ok(())
}

pub async fn schema(pool: &PgPool) -> Result<Schema, Error> {
    let (tracked,): (bool,) = sqlx::query_as("select to_regclass('_sqlx_migrations') is not null")
        .fetch_one(pool)
        .await?;
    let applied: Vec<i64> = if tracked {
        sqlx::query_scalar("select version from _sqlx_migrations where success")
            .fetch_all(pool)
            .await?
    } else {
        Vec::new()
    };
    let pending = MIGRATOR
        .iter()
        .filter(|step| !step.migration_type.is_down_migration())
        .filter(|step| !applied.contains(&step.version))
        .count();
    if pending > 0 {
        return Ok(Schema::Behind { pending });
    }
    Ok(applied
        .into_iter()
        .filter(|&version| !MIGRATOR.version_exists(version))
        .max()
        .map_or(Schema::Current, |newest| Schema::Ahead { newest }))
}

pub async fn instance_key(pool: &PgPool, name: &str) -> Result<Vec<u8>, Error> {
    sqlx::query(
        "insert into instance_keys (name, key)
        values ($1, sha256(uuid_send(gen_random_uuid()) || uuid_send(gen_random_uuid())))
        on conflict (name) do nothing",
    )
    .bind(name)
    .execute(pool)
    .await?;
    let (key,) = sqlx::query_as("select key from instance_keys where name = $1")
        .bind(name)
        .fetch_one(pool)
        .await?;
    Ok(key)
}

pub async fn ping(pool: &PgPool) -> Result<(), Error> {
    sqlx::query("select 1").execute(pool).await?;
    Ok(())
}

fn unique_violation(err: sqlx::Error, taken: impl FnOnce(&str) -> Option<Error>) -> Error {
    err.as_database_error()
        .filter(|db| db.is_unique_violation())
        .and_then(|db| db.constraint())
        .and_then(taken)
        .unwrap_or(Error::Sqlx(err))
}

fn offset(page: i64, size: i64) -> i64 {
    (page.max(1) - 1).saturating_mul(size)
}

fn parse<T>(column: &str, text: &str) -> Result<T, sqlx::Error>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    text.parse().map_err(|err| sqlx::Error::ColumnDecode {
        index: column.to_owned(),
        source: Box::new(err),
    })
}

fn matcher(kind_column: &str, kind: &str, value: &str) -> Result<Matcher, sqlx::Error> {
    Matcher::parse(kind, value).map_err(|err| sqlx::Error::ColumnDecode {
        index: kind_column.to_owned(),
        source: Box::new(err),
    })
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;
    use sqlx::error::{DatabaseError, ErrorKind};

    use super::Schema;

    async fn exec(pool: &PgPool, sql: &'static str) -> Result<(), sqlx::Error> {
        sqlx::query(sql).execute(pool).await.map(drop)
    }

    async fn constraint(pool: &PgPool, sql: &'static str) -> Option<String> {
        let err = exec(pool, sql).await.expect_err(sql);
        err.as_database_error()
            .and_then(|db| db.constraint())
            .map(str::to_owned)
    }

    async fn two_repos(pool: &PgPool) {
        for sql in [
            "insert into owners (id, kind, name) overriding system value values (1, 'org', 'acme')",
            "insert into repos (id, owner_id, name) overriding system value values (1, 1, 'one'), (2, 1, 'two')",
            "insert into milestones (id, repo_id, title) overriding system value values (1, 1, 'm1'), (2, 2, 'm2')",
            "insert into labels (id, repo_id, name, color) overriding system value values (1, 1, 'l1', '#000000'), (2, 2, 'l2', '#000000')",
            "insert into issues (id, repo_id, number, title) overriding system value values (1, 1, 1, 'i1')",
            "insert into pull_requests (id, repo_id, number, title, source_branch, target_branch, head_sha) overriding system value \
             values (1, 1, 2, 'p1', 'topic', 'main', repeat('a', 40)), (2, 1, 3, 'p2', 'other', 'main', repeat('a', 40))",
            "insert into pr_comments (id, pr_id, body) overriding system value values (1, 1, 'c1'), (2, 2, 'c2')",
        ] {
            exec(pool, sql).await.expect(sql);
        }
    }

    #[sqlx::test]
    async fn references_stay_inside_their_repo(pool: PgPool) {
        two_repos(&pool).await;
        let cases = [
            (
                "update issues set milestone_id = 2 where id = 1",
                "issues_repo_id_milestone_id_fkey",
            ),
            (
                "insert into issue_labels (repo_id, issue_id, label_id) values (1, 1, 2)",
                "issue_labels_repo_id_label_id_fkey",
            ),
            (
                "insert into issue_labels (repo_id, issue_id, label_id) values (2, 1, 2)",
                "issue_labels_repo_id_issue_id_fkey",
            ),
            (
                "insert into issue_events (repo_id, issue_id, event) values (2, 1, '{\"kind\": \"closed\"}')",
                "issue_events_repo_id_issue_id_fkey",
            ),
            (
                "insert into pipelines (repo_id, pr_id, ref, commit_sha, trigger) values (2, 1, 'refs/heads/main', repeat('a', 40), 'push')",
                "pipelines_repo_id_pr_id_fkey",
            ),
            (
                "insert into pr_comments (id, pr_id, parent_id, body) overriding system value values (3, 2, 1, 'reply')",
                "pr_comments_pr_id_parent_id_fkey",
            ),
            (
                "insert into pr_tasks (pr_id, comment_id, body) values (2, 1, 'task')",
                "pr_tasks_pr_id_comment_id_fkey",
            ),
            (
                "insert into pr_events (repo_id, pr_id, event) values (2, 1, '{\"kind\": \"declined\"}')",
                "pr_events_repo_id_pr_id_fkey",
            ),
        ];
        for (sql, name) in cases {
            assert_eq!(constraint(&pool, sql).await.as_deref(), Some(name), "{sql}");
        }
    }

    #[sqlx::test]
    async fn same_repo_references_are_kept_and_cleared(pool: PgPool) {
        two_repos(&pool).await;
        for sql in [
            "update issues set milestone_id = 1 where id = 1",
            "insert into issue_labels (repo_id, issue_id, label_id) values (1, 1, 1)",
            "insert into issue_events (repo_id, issue_id, event) values (1, 1, '{\"kind\": \"closed\"}')",
            "insert into pipelines (repo_id, pr_id, ref, commit_sha, trigger) values (1, 1, 'refs/heads/main', repeat('a', 40), 'push')",
            "insert into pr_comments (id, pr_id, parent_id, body) overriding system value values (3, 1, 1, 'reply')",
            "insert into pr_tasks (pr_id, comment_id, body) values (1, 1, 'task')",
            "delete from milestones where id = 1",
            "delete from pull_requests where id = 1",
        ] {
            exec(&pool, sql).await.expect(sql);
        }
        let (repo, milestone): (i64, Option<i64>) =
            sqlx::query_as("select repo_id, milestone_id from issues where id = 1")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((repo, milestone), (1, None));
        let (repo, pr): (i64, Option<i64>) = sqlx::query_as("select repo_id, pr_id from pipelines")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!((repo, pr), (1, None));
    }

    #[sqlx::test]
    async fn merge_and_resolve_fields_follow_state(pool: PgPool) {
        two_repos(&pool).await;
        for sql in [
            "insert into owners (id, kind, name) overriding system value values (2, 'user', 'alice')",
            "insert into users (id, email, password_hash) values (2, 'alice@example.com', 'x')",
            "insert into pr_tasks (id, pr_id, body) overriding system value values (1, 1, 'task')",
        ] {
            exec(&pool, sql).await.expect(sql);
        }
        for sql in [
            "update pull_requests set state = 'declined', closed_at = now(), merged_at = now(), merge_sha = repeat('b', 40) where id = 1",
            "update pull_requests set merge_strategy = 'squash', merge_sha = repeat('b', 40) where id = 1",
            "update pull_requests set state = 'declined', closed_at = now(), merged_by = 2 where id = 1",
            "update pull_requests set state = 'merged', closed_at = now(), merged_at = now(), merge_strategy = 'merge' where id = 1",
            "update pr_tasks set resolved_by = 2 where id = 1",
        ] {
            let err = exec(&pool, sql).await.expect_err(sql);
            assert!(
                matches!(
                    err.as_database_error().map(DatabaseError::kind),
                    Some(ErrorKind::CheckViolation)
                ),
                "{sql}: {err}"
            );
        }
        for sql in [
            "update pull_requests set state = 'merged', closed_at = now(), merged_at = now(), \
             merge_strategy = 'merge', merge_sha = repeat('b', 40), merged_by = 2 where id = 1",
            "update pr_tasks set state = 'resolved', resolved_at = now(), resolved_by = 2 where id = 1",
        ] {
            exec(&pool, sql).await.expect(sql);
        }
    }

    #[sqlx::test]
    async fn owner_delete_is_refused_until_its_repos_leave_disk(pool: PgPool) {
        two_repos(&pool).await;
        assert_eq!(
            constraint(&pool, "delete from owners where id = 1")
                .await
                .as_deref(),
            Some("repos_owner_id_fkey")
        );
    }

    #[sqlx::test]
    async fn issues_and_pull_requests_share_numbers(pool: PgPool) {
        two_repos(&pool).await;
        let (next,): (i64,) = sqlx::query_as("select next_number from repos where id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(next, 1);
        let columns: Vec<(String,)> = sqlx::query_as(
            "select column_name::text from information_schema.columns \
             where table_name = 'repos' and column_name like 'next\\_%'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(columns, [("next_number".to_owned(),)]);
    }

    #[sqlx::test]
    async fn the_instance_key_is_made_once_and_kept(pool: PgPool) {
        let first = super::instance_key(&pool, "image_proxy").await.unwrap();
        assert_eq!(first.len(), 32);
        assert_eq!(
            super::instance_key(&pool, "image_proxy").await.unwrap(),
            first
        );
        assert!(super::instance_key(&pool, "other").await.is_err());
    }

    #[sqlx::test(migrations = false)]
    async fn schema_reports_pending_and_unknown_migrations(pool: PgPool) {
        let all = super::MIGRATOR.iter().count();
        assert_eq!(
            super::schema(&pool).await.unwrap(),
            Schema::Behind { pending: all }
        );
        super::migrate(&pool).await.unwrap();
        assert_eq!(super::schema(&pool).await.unwrap(), Schema::Current);

        exec(&pool, "insert into _sqlx_migrations (version, description, success, checksum, execution_time) \
             values (99_990_101_000_000, 'from a newer binary', true, '\\x00', 0)")
        .await
        .unwrap();
        assert_eq!(
            super::schema(&pool).await.unwrap(),
            Schema::Ahead {
                newest: 99_990_101_000_000
            }
        );

        exec(
            &pool,
            "update _sqlx_migrations set success = false where version = 8",
        )
        .await
        .unwrap();
        exec(&pool, "delete from _sqlx_migrations where version = 7")
            .await
            .unwrap();
        assert_eq!(
            super::schema(&pool).await.unwrap(),
            Schema::Behind { pending: 2 }
        );
    }

    #[sqlx::test]
    async fn every_foreign_key_has_an_index(pool: PgPool) {
        let missing: Vec<(String,)> = sqlx::query_as(
            "select c.conname::text from pg_constraint c \
             where c.contype = 'f' and not exists ( \
                 select 1 from pg_index i where i.indrelid = c.conrelid and ( \
                     ((i.indkey::int2[])[0:cardinality(c.conkey) - 1] @> c.conkey \
                         and (i.indkey::int2[])[0:cardinality(c.conkey) - 1] <@ c.conkey) \
                     or (i.indisunique and i.indkey::int2[] <@ c.conkey))) \
             order by 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(missing, []);
    }

    #[sqlx::test]
    async fn an_older_binary_migrates_a_database_a_newer_one_has_moved_on(pool: PgPool) {
        sqlx::query(
            "insert into _sqlx_migrations (version, description, success, checksum, execution_time)
            values (99990101000000, 'from a newer release', true, '\\x00', 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        super::migrate(&pool).await.unwrap();
        assert_eq!(
            super::schema(&pool).await.unwrap(),
            Schema::Ahead {
                newest: 99_990_101_000_000
            }
        );
    }
}
