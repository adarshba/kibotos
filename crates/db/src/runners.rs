use serde::Serialize;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{Error, unique_violation};

macro_rules! columns {
    () => {
        "r.id, r.name, o.name as created_by, r.created_at, r.last_seen_at,
        (select count(*) from jobs j where j.runner_id = r.id and j.status = 'running') as running"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Runner {
    pub id: i64,
    pub name: String,
    /// Username of the admin who made it
    #[schema(required = true)]
    pub created_by: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub last_seen_at: Option<OffsetDateTime>,
    /// Jobs it is running now
    pub running: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Agent {
    pub id: i64,
    pub name: String,
}

pub async fn create(
    pool: &PgPool,
    name: &str,
    token_hash: &[u8],
    created_by: Option<i64>,
) -> Result<Runner, Error> {
    sqlx::query_as(concat!(
        "with r as (
            insert into runners (name, token_hash, created_by) values ($1, $2, $3)
            returning *
        )
        select ",
        columns!(),
        " from r left join owners o on o.id = r.created_by"
    ))
    .bind(name)
    .bind(token_hash)
    .bind(created_by)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "runners_name_key").then_some(Error::RunnerExists)
        })
    })
}

pub async fn list(pool: &PgPool) -> Result<Vec<Runner>, Error> {
    let runners = sqlx::query_as(concat!(
        "select ",
        columns!(),
        " from runners r left join owners o on o.id = r.created_by order by r.name"
    ))
    .fetch_all(pool)
    .await?;
    Ok(runners)
}

pub async fn delete(pool: &PgPool, id: i64) -> Result<bool, Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "update jobs set lease_expires_at = now() - interval '1 second'
        where runner_id = $1 and status = 'running'",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let done = sqlx::query("delete from runners where id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(done.rows_affected() == 1)
}

pub async fn authenticate(pool: &PgPool, token_hash: &[u8]) -> Result<Option<Agent>, Error> {
    let agent = sqlx::query_as(
        "with found as (
            select id, name from runners where token_hash = $1
        ), touched as (
            update runners set last_seen_at = now()
            where id = (select id from found)
                and (last_seen_at is null or last_seen_at < now() - interval '30 seconds')
        )
        select * from found",
    )
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;
    Ok(agent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::fixture;

    async fn last_seen(pool: &PgPool, id: i64) -> Option<OffsetDateTime> {
        let (at,) = sqlx::query_as("select last_seen_at from runners where id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
        at
    }

    #[sqlx::test]
    async fn create_list_and_name_clash(pool: PgPool) {
        let admin = fixture(&pool, "root").await;
        let one = create(&pool, "one", b"h1", Some(admin.id)).await.unwrap();
        assert_eq!(
            (one.name.as_str(), one.created_by.as_deref(), one.running),
            ("one", Some("root"), 0)
        );
        assert_eq!(one.last_seen_at, None);
        let err = create(&pool, "one", b"h2", None).await.unwrap_err();
        assert!(matches!(err, Error::RunnerExists), "{err:?}");
        let err = create(&pool, "Bad Name", b"h3", None).await.unwrap_err();
        assert!(matches!(err, Error::Sqlx(_)), "{err:?}");
        let two = create(&pool, "a-two", b"h4", None).await.unwrap();
        assert_eq!(list(&pool).await.unwrap(), [two, one]);
    }

    #[sqlx::test]
    async fn authenticate_finds_by_hash_and_records_sightings_every_30_seconds(pool: PgPool) {
        let runner = create(&pool, "one", b"h1", None).await.unwrap();
        assert_eq!(authenticate(&pool, b"nope").await.unwrap(), None);
        let agent = authenticate(&pool, b"h1").await.unwrap().unwrap();
        assert_eq!(
            agent,
            Agent {
                id: runner.id,
                name: "one".into()
            }
        );
        let first = last_seen(&pool, runner.id).await;
        assert!(first.is_some());
        authenticate(&pool, b"h1").await.unwrap();
        assert_eq!(last_seen(&pool, runner.id).await, first);
        sqlx::query("update runners set last_seen_at = now() - interval '31 seconds'")
            .execute(&pool)
            .await
            .unwrap();
        let stale = last_seen(&pool, runner.id).await;
        authenticate(&pool, b"h1").await.unwrap();
        assert!(last_seen(&pool, runner.id).await > stale);
    }

    #[sqlx::test]
    async fn delete_removes_the_token(pool: PgPool) {
        let runner = create(&pool, "one", b"h1", None).await.unwrap();
        assert!(delete(&pool, runner.id).await.unwrap());
        assert!(!delete(&pool, runner.id).await.unwrap());
        assert_eq!(authenticate(&pool, b"h1").await.unwrap(), None);
        assert_eq!(list(&pool).await.unwrap(), []);
    }
}
