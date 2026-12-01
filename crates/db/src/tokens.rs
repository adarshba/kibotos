use kibotos_core::Scope;
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::users::{User, user_columns};
use crate::{Error, parse, unique_violation};

macro_rules! columns {
    () => {
        "t.id, t.name, t.scopes, t.created_at, t.expires_at, t.last_used_at"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Token {
    pub id: i64,
    pub name: String,
    pub scopes: Vec<Scope>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub last_used_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone)]
pub struct NewToken<'a> {
    pub user_id: i64,
    pub name: &'a str,
    pub token_hash: &'a [u8],
    pub scopes: &'a [Scope],
    pub expires_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone)]
pub struct Bearer {
    pub id: i64,
    pub scopes: Vec<Scope>,
    pub user: User,
}

fn scopes(row: &PgRow) -> sqlx::Result<Vec<Scope>> {
    row.try_get::<Vec<String>, _>("scopes")?
        .iter()
        .map(|scope| parse("scopes", scope))
        .collect()
}

impl FromRow<'_, PgRow> for Token {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            scopes: scopes(row)?,
            created_at: row.try_get("created_at")?,
            expires_at: row.try_get("expires_at")?,
            last_used_at: row.try_get("last_used_at")?,
        })
    }
}

impl FromRow<'_, PgRow> for Bearer {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("token_id")?,
            scopes: scopes(row)?,
            user: User::from_row(row)?,
        })
    }
}

pub async fn create(pool: &PgPool, token: NewToken<'_>) -> Result<Token, Error> {
    let scopes: Vec<&str> = token.scopes.iter().map(|scope| scope.as_str()).collect();
    sqlx::query_as(concat!(
        "with t as (
            insert into access_tokens (user_id, name, token_hash, scopes, expires_at)
            values ($1, $2, $3, $4, $5)
            returning *
        )
        select ",
        columns!(),
        " from t"
    ))
    .bind(token.user_id)
    .bind(token.name)
    .bind(token.token_hash)
    .bind(scopes)
    .bind(token.expires_at)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "access_tokens_user_id_name_key").then_some(Error::TokenNameTaken)
        })
    })
}

pub async fn list(pool: &PgPool, user_id: i64) -> Result<Vec<Token>, Error> {
    let tokens = sqlx::query_as(concat!(
        "select ",
        columns!(),
        " from access_tokens t where t.user_id = $1 order by t.created_at desc, t.id desc"
    ))
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(tokens)
}

pub async fn delete(pool: &PgPool, user_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from access_tokens where id = $1 and user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn find(pool: &PgPool, token_hash: &[u8]) -> Result<Option<Bearer>, Error> {
    let bearer = sqlx::query_as(concat!(
        "with found as (
            select t.id as token_id, t.scopes, ",
        user_columns!(),
        " from access_tokens t
            join users u on u.id = t.user_id
            join owners o on o.id = u.id
            where t.token_hash = $1 and (t.expires_at is null or t.expires_at > now())
        ), touched as (
            update access_tokens set last_used_at = now()
            where id = (select token_id from found)
                and (last_used_at is null or last_used_at < now() - interval '1 minute')
        )
        select * from found"
    ))
    .bind(token_hash)
    .fetch_optional(pool)
    .await?;
    Ok(bearer)
}

#[cfg(test)]
mod tests {
    use time::Duration;

    use super::*;
    use crate::users::fixture;

    fn new<'a>(user_id: i64, name: &'a str, hash: &'a [u8]) -> NewToken<'a> {
        NewToken {
            user_id,
            name,
            token_hash: hash,
            scopes: &[Scope::RepoRead],
            expires_at: None,
        }
    }

    async fn last_used(pool: &PgPool, id: i64) -> Option<OffsetDateTime> {
        let (at,) = sqlx::query_as("select last_used_at from access_tokens where id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
        at
    }

    #[sqlx::test]
    async fn create_returns_the_stored_token(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let expires = (OffsetDateTime::now_utc() + Duration::days(30))
            .replace_nanosecond(0)
            .unwrap();
        let token = create(
            &pool,
            NewToken {
                scopes: &[Scope::RepoWrite, Scope::Admin],
                expires_at: Some(expires),
                ..new(alice.id, "ci", b"h1")
            },
        )
        .await
        .unwrap();
        assert_eq!(token.name, "ci");
        assert_eq!(token.scopes, [Scope::RepoWrite, Scope::Admin]);
        assert_eq!(token.expires_at, Some(expires));
        assert_eq!(token.last_used_at, None);
        assert_eq!(list(&pool, alice.id).await.unwrap(), [token]);
    }

    #[sqlx::test]
    async fn names_are_unique_per_user(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        create(&pool, new(alice.id, "ci", b"h1")).await.unwrap();
        let err = create(&pool, new(alice.id, "ci", b"h2")).await.unwrap_err();
        assert!(matches!(err, Error::TokenNameTaken), "{err:?}");
        create(&pool, new(bob.id, "ci", b"h3")).await.unwrap();
    }

    #[sqlx::test]
    async fn list_is_newest_first_and_per_user(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let first = create(&pool, new(alice.id, "first", b"h1")).await.unwrap();
        let second = create(&pool, new(alice.id, "second", b"h2")).await.unwrap();
        create(&pool, new(bob.id, "bobs", b"h3")).await.unwrap();

        let names: Vec<_> = list(&pool, alice.id)
            .await
            .unwrap()
            .into_iter()
            .map(|token| token.id)
            .collect();
        assert_eq!(names, [second.id, first.id]);
    }

    #[sqlx::test]
    async fn delete_only_touches_the_owners_token(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let token = create(&pool, new(alice.id, "ci", b"h1")).await.unwrap();

        assert!(!delete(&pool, bob.id, token.id).await.unwrap());
        assert!(find(&pool, b"h1").await.unwrap().is_some());
        assert!(delete(&pool, alice.id, token.id).await.unwrap());
        assert!(!delete(&pool, alice.id, token.id).await.unwrap());
        assert!(find(&pool, b"h1").await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn find_returns_user_and_scopes_and_records_use(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let token = create(&pool, new(alice.id, "ci", b"h1")).await.unwrap();

        let bearer = find(&pool, b"h1").await.unwrap().unwrap();
        assert_eq!(bearer.id, token.id);
        assert_eq!(bearer.scopes, [Scope::RepoRead]);
        assert_eq!(bearer.user, alice);
        assert!(last_used(&pool, token.id).await.is_some());
        assert!(find(&pool, b"nope").await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn use_is_recorded_at_most_once_a_minute(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let token = create(&pool, new(alice.id, "ci", b"h1")).await.unwrap();
        find(&pool, b"h1").await.unwrap();
        let first = last_used(&pool, token.id).await;

        find(&pool, b"h1").await.unwrap();
        assert_eq!(last_used(&pool, token.id).await, first);

        sqlx::query("update access_tokens set last_used_at = now() - interval '2 minutes'")
            .execute(&pool)
            .await
            .unwrap();
        let stale = last_used(&pool, token.id).await;
        find(&pool, b"h1").await.unwrap();
        assert!(last_used(&pool, token.id).await > stale);
    }

    #[sqlx::test]
    async fn expired_tokens_are_not_found(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        create(
            &pool,
            NewToken {
                expires_at: Some(OffsetDateTime::now_utc() - Duration::seconds(1)),
                ..new(alice.id, "old", b"h1")
            },
        )
        .await
        .unwrap();
        assert!(find(&pool, b"h1").await.unwrap().is_none());
    }
}
