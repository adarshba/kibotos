use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;

use crate::Error;
use crate::users::{User, user_columns};

#[derive(Debug, Clone, FromRow)]
pub struct Session {
    #[sqlx(rename = "session_id")]
    pub id: i64,
    #[sqlx(flatten)]
    pub user: User,
}

pub async fn create(
    pool: &PgPool,
    user_id: i64,
    token_hash: &[u8],
    expires_at: OffsetDateTime,
) -> Result<i64, Error> {
    let (id,) = sqlx::query_as(
        "insert into sessions (user_id, token_hash, expires_at) values ($1, $2, $3) returning id",
    )
    .bind(user_id)
    .bind(token_hash)
    .bind(expires_at)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

pub async fn find(pool: &PgPool, token_hash: &[u8]) -> Result<Option<Session>, Error> {
    let session = sqlx::query_as(concat!(
        "select s.id as session_id, ",
        user_columns!(),
        " from sessions s
        join users u on u.id = s.user_id
        join owners o on o.id = u.id
        where s.token_hash = $1 and s.expires_at > now()"
    ))
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;
    Ok(session)
}

pub async fn delete(pool: &PgPool, id: i64) -> Result<(), Error> {
    sqlx::query("delete from sessions where id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_all(pool: &PgPool, user_id: i64) -> Result<(), Error> {
    sqlx::query("delete from sessions where user_id = $1")
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn delete_others(pool: &PgPool, user_id: i64, keep: i64) -> Result<(), Error> {
    sqlx::query("delete from sessions where user_id = $1 and id <> $2")
        .bind(user_id)
        .bind(keep)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn purge_expired(pool: &PgPool) -> Result<u64, Error> {
    let done = sqlx::query("delete from sessions where expires_at <= now()")
        .execute(pool)
        .await?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use time::Duration;

    use super::*;
    use crate::users::fixture;

    fn in_a_day() -> OffsetDateTime {
        OffsetDateTime::now_utc() + Duration::days(1)
    }

    async fn expire(pool: &PgPool, id: i64) {
        sqlx::query(
            "update sessions set created_at = now() - interval '2 days', \
             expires_at = now() - interval '1 second' where id = $1",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }

    #[sqlx::test]
    async fn create_then_find_by_hash(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let id = create(&pool, alice.id, b"hash-a", in_a_day())
            .await
            .unwrap();

        let found = find(&pool, b"hash-a").await.unwrap().unwrap();
        assert_eq!(found.id, id);
        assert_eq!(found.user, alice);
        assert!(find(&pool, b"hash-b").await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn expired_sessions_are_not_found_and_purged(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let old = create(&pool, alice.id, b"old", in_a_day()).await.unwrap();
        create(&pool, alice.id, b"new", in_a_day()).await.unwrap();
        expire(&pool, old).await;

        assert!(find(&pool, b"old").await.unwrap().is_none());
        assert_eq!(purge_expired(&pool).await.unwrap(), 1);
        assert!(find(&pool, b"new").await.unwrap().is_some());
    }

    #[sqlx::test]
    async fn delete_removes_one_session(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let one = create(&pool, alice.id, b"one", in_a_day()).await.unwrap();
        create(&pool, alice.id, b"two", in_a_day()).await.unwrap();

        delete(&pool, one).await.unwrap();
        assert!(find(&pool, b"one").await.unwrap().is_none());
        assert!(find(&pool, b"two").await.unwrap().is_some());
    }

    #[sqlx::test]
    async fn delete_others_keeps_the_current_one_and_other_users(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let keep = create(&pool, alice.id, b"keep", in_a_day()).await.unwrap();
        create(&pool, alice.id, b"drop", in_a_day()).await.unwrap();
        create(&pool, bob.id, b"bob", in_a_day()).await.unwrap();

        delete_others(&pool, alice.id, keep).await.unwrap();
        assert!(find(&pool, b"keep").await.unwrap().is_some());
        assert!(find(&pool, b"drop").await.unwrap().is_none());
        assert!(find(&pool, b"bob").await.unwrap().is_some());
    }

    #[sqlx::test]
    async fn delete_all_ends_every_session_of_one_user(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        create(&pool, alice.id, b"a1", in_a_day()).await.unwrap();
        create(&pool, alice.id, b"a2", in_a_day()).await.unwrap();
        create(&pool, bob.id, b"bob", in_a_day()).await.unwrap();

        delete_all(&pool, alice.id).await.unwrap();
        assert!(find(&pool, b"a1").await.unwrap().is_none());
        assert!(find(&pool, b"a2").await.unwrap().is_none());
        assert!(find(&pool, b"bob").await.unwrap().is_some());
    }
}
