use serde::Serialize;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{Error, unique_violation};

macro_rules! columns {
    () => {
        "k.id, k.title, split_part(k.public_key, ' ', 1) as algorithm, k.fingerprint, \
         k.created_at, k.last_used_at"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct SshKey {
    pub id: i64,
    pub title: String,
    pub algorithm: String,
    pub fingerprint: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub last_used_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, Copy)]
pub struct NewKey<'a> {
    pub user_id: i64,
    pub title: &'a str,
    pub public_key: &'a str,
    pub fingerprint: &'a str,
}

pub async fn create(pool: &PgPool, key: NewKey<'_>) -> Result<SshKey, Error> {
    sqlx::query_as(concat!(
        "with k as (
            insert into ssh_keys (user_id, title, public_key, fingerprint)
            values ($1, $2, $3, $4)
            returning *
        )
        select ",
        columns!(),
        " from k"
    ))
    .bind(key.user_id)
    .bind(key.title)
    .bind(key.public_key)
    .bind(key.fingerprint)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "ssh_keys_fingerprint_key").then_some(Error::KeyTaken)
        })
    })
}

pub async fn list(pool: &PgPool, user_id: i64) -> Result<Vec<SshKey>, Error> {
    let keys = sqlx::query_as(concat!(
        "select ",
        columns!(),
        " from ssh_keys k where k.user_id = $1 order by k.created_at desc, k.id desc"
    ))
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(keys)
}

pub async fn delete(pool: &PgPool, user_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from ssh_keys where id = $1 and user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::fixture;

    fn key(user_id: i64, fingerprint: &str) -> NewKey<'_> {
        NewKey {
            user_id,
            title: "laptop",
            public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGnf",
            fingerprint,
        }
    }

    #[sqlx::test]
    async fn create_reports_algorithm_and_lists(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = create(&pool, key(alice.id, "SHA256:a")).await.unwrap();
        assert_eq!(created.title, "laptop");
        assert_eq!(created.algorithm, "ssh-ed25519");
        assert_eq!(created.fingerprint, "SHA256:a");
        assert_eq!(created.last_used_at, None);
        assert_eq!(list(&pool, alice.id).await.unwrap(), [created]);
    }

    #[sqlx::test]
    async fn a_key_belongs_to_one_user_only(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        create(&pool, key(alice.id, "SHA256:a")).await.unwrap();
        for user in [alice.id, bob.id] {
            let err = create(&pool, key(user, "SHA256:a")).await.unwrap_err();
            assert!(matches!(err, Error::KeyTaken), "{err:?}");
        }
    }

    #[sqlx::test]
    async fn list_is_newest_first_and_per_user(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let first = create(&pool, key(alice.id, "SHA256:a")).await.unwrap();
        let second = create(&pool, key(alice.id, "SHA256:b")).await.unwrap();
        create(&pool, key(bob.id, "SHA256:c")).await.unwrap();
        assert_eq!(list(&pool, alice.id).await.unwrap(), [second, first]);
    }

    #[sqlx::test]
    async fn delete_only_touches_the_owners_key(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let created = create(&pool, key(alice.id, "SHA256:a")).await.unwrap();

        assert!(!delete(&pool, bob.id, created.id).await.unwrap());
        assert_eq!(list(&pool, alice.id).await.unwrap().len(), 1);
        assert!(delete(&pool, alice.id, created.id).await.unwrap());
        assert_eq!(list(&pool, alice.id).await.unwrap(), Vec::<SshKey>::new());
        create(&pool, key(bob.id, "SHA256:a")).await.unwrap();
    }
}
