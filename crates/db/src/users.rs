use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;

use crate::Error;

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub email: String,
    pub display_name: String,
    pub is_admin: bool,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy)]
pub struct NewUser<'a> {
    pub username: &'a str,
    pub email: &'a str,
    pub display_name: &'a str,
    pub password_hash: &'a str,
}

pub async fn create(pool: &PgPool, user: NewUser<'_>) -> Result<User, Error> {
    sqlx::query_as(
        "with owner as (
            insert into owners (kind, name) values ('user', $1)
            returning id
        )
        insert into users (id, email, display_name, password_hash)
        select id, $2, $3, $4 from owner
        returning id, $1::text as username, email, display_name, is_admin, created_at",
    )
    .bind(user.username)
    .bind(user.email)
    .bind(user.display_name)
    .bind(user.password_hash)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        match err
            .as_database_error()
            .filter(|db| db.is_unique_violation())
            .and_then(|db| db.constraint())
        {
            Some("owners_name_key") => Error::UsernameTaken,
            Some("users_email_key") => Error::EmailTaken,
            _ => Error::Sqlx(err),
        }
    })
}

pub async fn find_by_username(pool: &PgPool, username: &str) -> Result<Option<User>, Error> {
    let user = sqlx::query_as(
        "select u.id, o.name as username, u.email, u.display_name, u.is_admin, u.created_at
        from users u
        join owners o on o.id = u.id
        where o.name = $1",
    )
    .bind(username)
    .fetch_optional(pool)
    .await?;
    Ok(user)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alice() -> NewUser<'static> {
        NewUser {
            username: "alice",
            email: "alice@example.com",
            display_name: "Alice",
            password_hash: "$argon2id$stub",
        }
    }

    #[sqlx::test]
    async fn create_then_find(pool: PgPool) {
        let created = create(&pool, alice()).await.unwrap();
        assert_eq!(created.username, "alice");
        assert_eq!(created.email, "alice@example.com");
        assert_eq!(created.display_name, "Alice");
        assert!(!created.is_admin);

        let found = find_by_username(&pool, "alice").await.unwrap();
        assert_eq!(found, Some(created));
    }

    #[sqlx::test]
    async fn find_missing_is_none(pool: PgPool) {
        assert_eq!(find_by_username(&pool, "nobody").await.unwrap(), None);
    }

    #[sqlx::test]
    async fn duplicate_username_is_taken(pool: PgPool) {
        create(&pool, alice()).await.unwrap();
        let err = create(
            &pool,
            NewUser {
                email: "other@example.com",
                ..alice()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::UsernameTaken), "{err:?}");
    }

    #[sqlx::test]
    async fn email_is_unique_ignoring_case(pool: PgPool) {
        create(&pool, alice()).await.unwrap();
        let err = create(
            &pool,
            NewUser {
                username: "alice2",
                email: "Alice@Example.COM",
                ..alice()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::EmailTaken), "{err:?}");
    }

    #[sqlx::test]
    async fn username_taken_by_org(pool: PgPool) {
        sqlx::query("insert into owners (kind, name) values ('org', 'alice')")
            .execute(&pool)
            .await
            .unwrap();
        let err = create(&pool, alice()).await.unwrap_err();
        assert!(matches!(err, Error::UsernameTaken), "{err:?}");
    }

    #[sqlx::test]
    async fn invalid_username_is_rejected_by_schema(pool: PgPool) {
        for username in ["Alice", "../x", "a..b", "x.git", ""] {
            let err = create(
                &pool,
                NewUser {
                    username,
                    ..alice()
                },
            )
            .await
            .unwrap_err();
            let Error::Sqlx(err) = err else {
                panic!("{username}: {err:?}");
            };
            assert_eq!(
                err.as_database_error().and_then(|db| db.constraint()),
                Some("owners_name_check"),
                "{username}"
            );
        }
        assert_eq!(find_by_username(&pool, "Alice").await.unwrap(), None);
    }

    #[sqlx::test]
    async fn owner_kind_must_match_table(pool: PgPool) {
        let (id,): (i64,) =
            sqlx::query_as("insert into owners (kind, name) values ('org', 'acme') returning id")
                .fetch_one(&pool)
                .await
                .unwrap();
        let err =
            sqlx::query("insert into users (id, email, password_hash) values ($1, 'a@b.c', 'x')")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|db| db.constraint()),
            Some("users_id_kind_fkey")
        );
    }
}
