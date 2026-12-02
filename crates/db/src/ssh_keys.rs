use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::users::{User, user_columns};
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

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct DeployKey {
    pub id: i64,
    pub title: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub read_only: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub last_used_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Signer {
    User {
        key: i64,
        user: User,
    },
    Deploy {
        key: i64,
        repo_id: i64,
        read_only: bool,
    },
}

impl FromRow<'_, PgRow> for Signer {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let key = row.try_get("key_id")?;
        match row.try_get::<Option<i64>, _>("repo_id")? {
            Some(repo_id) => Ok(Signer::Deploy {
                key,
                repo_id,
                read_only: row.try_get("read_only")?,
            }),
            None => Ok(Signer::User {
                key,
                user: User::from_row(row)?,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewKey<'a> {
    pub user_id: i64,
    pub title: &'a str,
    pub public_key: &'a str,
    pub fingerprint: &'a str,
}

#[derive(Debug, Clone, Copy)]
pub struct NewDeployKey<'a> {
    pub repo_id: i64,
    pub title: &'a str,
    pub public_key: &'a str,
    pub fingerprint: &'a str,
    pub read_only: bool,
}

fn taken(err: sqlx::Error) -> Error {
    unique_violation(err, |constraint| {
        (constraint == "ssh_keys_fingerprint_key").then_some(Error::KeyTaken)
    })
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
    .map_err(taken)
}

pub async fn deploy_create(pool: &PgPool, key: NewDeployKey<'_>) -> Result<DeployKey, Error> {
    sqlx::query_as(concat!(
        "with k as (
            insert into ssh_keys (repo_id, title, public_key, fingerprint, read_only)
            values ($1, $2, $3, $4, $5)
            returning *
        )
        select ",
        columns!(),
        ", k.read_only from k"
    ))
    .bind(key.repo_id)
    .bind(key.title)
    .bind(key.public_key)
    .bind(key.fingerprint)
    .bind(key.read_only)
    .fetch_one(pool)
    .await
    .map_err(taken)
}

pub async fn deploy_list(pool: &PgPool, repo_id: i64) -> Result<Vec<DeployKey>, Error> {
    let keys = sqlx::query_as(concat!(
        "select ",
        columns!(),
        ", k.read_only from ssh_keys k where k.repo_id = $1 order by k.created_at desc, k.id desc"
    ))
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    Ok(keys)
}

pub async fn deploy_delete(pool: &PgPool, repo_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from ssh_keys where id = $1 and repo_id = $2")
        .bind(id)
        .bind(repo_id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn deploy_title(pool: &PgPool, id: i64) -> Result<Option<String>, Error> {
    let title: Option<(String,)> =
        sqlx::query_as("select title from ssh_keys where id = $1 and repo_id is not null")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(title.map(|(title,)| title))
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

pub async fn find(pool: &PgPool, fingerprint: &str) -> Result<Option<Signer>, Error> {
    let signer = sqlx::query_as(concat!(
        "with found as (
            select k.id as key_id, k.repo_id, k.read_only, ",
        user_columns!(),
        " from ssh_keys k
            left join users u on u.id = k.user_id
            left join owners o on o.id = u.id
            where k.fingerprint = $1
        ), touched as (
            update ssh_keys set last_used_at = now()
            where id = (select key_id from found)
                and (last_used_at is null or last_used_at < now() - interval '1 minute')
        )
        select * from found"
    ))
    .bind(fingerprint)
    .fetch_optional(pool)
    .await?;
    Ok(signer)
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

    async fn last_used(pool: &PgPool, id: i64) -> Option<OffsetDateTime> {
        let (at,) = sqlx::query_as("select last_used_at from ssh_keys where id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
        at
    }

    #[sqlx::test]
    async fn find_returns_the_key_and_its_user_and_records_use(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = create(&pool, key(alice.id, "SHA256:a")).await.unwrap();

        let signer = find(&pool, "SHA256:a").await.unwrap().unwrap();
        assert_eq!(
            signer,
            Signer::User {
                key: created.id,
                user: alice
            }
        );
        assert!(last_used(&pool, created.id).await.is_some());
        assert!(find(&pool, "SHA256:b").await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn key_use_is_recorded_at_most_once_a_minute(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = create(&pool, key(alice.id, "SHA256:a")).await.unwrap();
        find(&pool, "SHA256:a").await.unwrap();
        let first = last_used(&pool, created.id).await;

        find(&pool, "SHA256:a").await.unwrap();
        assert_eq!(last_used(&pool, created.id).await, first);

        sqlx::query("update ssh_keys set last_used_at = now() - interval '2 minutes'")
            .execute(&pool)
            .await
            .unwrap();
        let stale = last_used(&pool, created.id).await;
        find(&pool, "SHA256:a").await.unwrap();
        assert!(last_used(&pool, created.id).await > stale);
    }

    async fn repo(pool: &PgPool, owner: i64, name: &str) -> i64 {
        let (id,): (i64,) =
            sqlx::query_as("insert into repos (owner_id, name) values ($1, $2) returning id")
                .bind(owner)
                .bind(name)
                .fetch_one(pool)
                .await
                .unwrap();
        id
    }

    fn deploy(repo_id: i64, fingerprint: &str, read_only: bool) -> NewDeployKey<'_> {
        NewDeployKey {
            repo_id,
            title: "ci",
            public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGnf",
            fingerprint,
            read_only,
        }
    }

    #[sqlx::test]
    async fn deploy_keys_belong_to_one_repo_and_sign_in_as_it(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let web = repo(&pool, alice.id, "web").await;
        let created = deploy_create(&pool, deploy(app, "SHA256:d", true))
            .await
            .unwrap();
        assert_eq!(
            (
                created.title.as_str(),
                created.algorithm.as_str(),
                created.read_only
            ),
            ("ci", "ssh-ed25519", true)
        );
        assert_eq!(
            deploy_list(&pool, app).await.unwrap(),
            std::slice::from_ref(&created)
        );
        assert_eq!(deploy_list(&pool, web).await.unwrap(), []);
        assert_eq!(list(&pool, alice.id).await.unwrap(), [], "not a user key");
        assert_eq!(
            find(&pool, "SHA256:d").await.unwrap().unwrap(),
            Signer::Deploy {
                key: created.id,
                repo_id: app,
                read_only: true
            }
        );
        assert_eq!(
            deploy_title(&pool, created.id).await.unwrap().as_deref(),
            Some("ci")
        );
        assert!(!delete(&pool, alice.id, created.id).await.unwrap());
        assert!(!deploy_delete(&pool, web, created.id).await.unwrap());
        assert!(deploy_delete(&pool, app, created.id).await.unwrap());
        assert!(find(&pool, "SHA256:d").await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn one_fingerprint_is_a_user_key_or_a_deploy_key_never_both(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let app = repo(&pool, alice.id, "app").await;
        let web = repo(&pool, alice.id, "web").await;
        create(&pool, key(alice.id, "SHA256:u")).await.unwrap();
        deploy_create(&pool, deploy(app, "SHA256:d", false))
            .await
            .unwrap();
        for err in [
            deploy_create(&pool, deploy(web, "SHA256:u", true))
                .await
                .unwrap_err(),
            deploy_create(&pool, deploy(web, "SHA256:d", true))
                .await
                .unwrap_err(),
            create(&pool, key(alice.id, "SHA256:d")).await.unwrap_err(),
        ] {
            assert!(matches!(err, Error::KeyTaken), "{err:?}");
        }
        let err = sqlx::query(
            "insert into ssh_keys (user_id, repo_id, read_only, title, public_key, fingerprint) \
             values ($1, $2, true, 't', 'k', 'SHA256:x')",
        )
        .bind(alice.id)
        .bind(app)
        .execute(&pool)
        .await
        .unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|db| db.constraint()),
            Some("ssh_keys_holder_check")
        );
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
