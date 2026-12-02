use serde::Serialize;
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{Error, unique_violation};

macro_rules! user_columns {
    () => {
        "u.id, o.name as username, u.email, u.display_name, u.is_admin, u.created_at"
    };
}
pub(crate) use user_columns;

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub email: String,
    pub display_name: String,
    pub is_admin: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, Copy)]
pub struct NewUser<'a> {
    pub username: &'a str,
    pub email: &'a str,
    pub display_name: &'a str,
    pub password_hash: &'a str,
    pub is_admin: bool,
}

#[derive(Debug, Clone, FromRow)]
pub struct Credentials {
    #[sqlx(flatten)]
    pub user: User,
    pub password_hash: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Profile<'a> {
    pub display_name: Option<&'a str>,
    pub email: Option<&'a str>,
}

fn taken(constraint: &str) -> Option<Error> {
    match constraint {
        "owners_name_key" => Some(Error::UsernameTaken),
        "users_email_key" => Some(Error::EmailTaken),
        _ => None,
    }
}

pub async fn create(pool: &PgPool, user: NewUser<'_>) -> Result<User, Error> {
    sqlx::query_as(
        "with owner as (
            insert into owners (kind, name) values ('user', $1)
            returning id
        )
        insert into users (id, email, display_name, password_hash, is_admin)
        select id, $2, $3, $4, $5 from owner
        returning id, $1::text as username, email, display_name, is_admin, created_at",
    )
    .bind(user.username)
    .bind(user.email)
    .bind(user.display_name)
    .bind(user.password_hash)
    .bind(user.is_admin)
    .fetch_one(pool)
    .await
    .map_err(|err| unique_violation(err, taken))
}

pub async fn find_by_username(pool: &PgPool, username: &str) -> Result<Option<User>, Error> {
    let user = sqlx::query_as(concat!(
        "select ",
        user_columns!(),
        " from users u join owners o on o.id = u.id where o.name = $1"
    ))
    .bind(username)
    .fetch_optional(pool)
    .await?;
    Ok(user)
}

pub async fn by_id(pool: &PgPool, id: i64) -> Result<Option<User>, Error> {
    let user = sqlx::query_as(concat!(
        "select ",
        user_columns!(),
        " from users u join owners o on o.id = u.id where u.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(user)
}

pub async fn existing(pool: &PgPool, usernames: &[String]) -> Result<Vec<String>, Error> {
    let found: Vec<(String,)> = sqlx::query_as(
        "select o.name from users u join owners o on o.id = u.id
        where o.name = any($1) order by o.name",
    )
    .bind(usernames)
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().map(|(name,)| name).collect())
}

pub async fn credentials(pool: &PgPool, login: &str) -> Result<Option<Credentials>, Error> {
    let found = sqlx::query_as(concat!(
        "select ",
        user_columns!(),
        ", u.password_hash from users u join owners o on o.id = u.id
        where o.name = lower($1) or lower(u.email) = lower($1)"
    ))
    .bind(login)
    .fetch_optional(pool)
    .await?;
    Ok(found)
}

pub async fn fold_login(pool: &PgPool, login: &str) -> Result<String, Error> {
    let (folded,) = sqlx::query_as("select lower($1)")
        .bind(login)
        .fetch_one(pool)
        .await?;
    Ok(folded)
}

pub async fn password_hash(pool: &PgPool, id: i64) -> Result<String, Error> {
    let (hash,) = sqlx::query_as("select password_hash from users where id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(hash)
}

pub async fn set_password(pool: &PgPool, id: i64, password_hash: &str) -> Result<(), Error> {
    sqlx::query("update users set password_hash = $2 where id = $1")
        .bind(id)
        .bind(password_hash)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn update(pool: &PgPool, id: i64, profile: Profile<'_>) -> Result<User, Error> {
    sqlx::query_as(concat!(
        "with u as (
            update users set
                display_name = coalesce($2, display_name),
                email = coalesce($3, email)
            where id = $1
            returning *
        )
        select ",
        user_columns!(),
        " from u join owners o on o.id = u.id"
    ))
    .bind(id)
    .bind(profile.display_name)
    .bind(profile.email)
    .fetch_one(pool)
    .await
    .map_err(|err| unique_violation(err, taken))
}

#[cfg(test)]
pub(crate) async fn fixture(pool: &PgPool, username: &str) -> User {
    create(
        pool,
        NewUser {
            username,
            email: &format!("{username}@example.com"),
            display_name: "",
            password_hash: "$argon2id$stub",
            is_admin: false,
        },
    )
    .await
    .unwrap()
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
            is_admin: false,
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
    async fn create_admin(pool: PgPool) {
        let admin = create(
            &pool,
            NewUser {
                is_admin: true,
                ..alice()
            },
        )
        .await
        .unwrap();
        assert!(admin.is_admin);
    }

    #[sqlx::test]
    async fn credentials_match_username_or_email_ignoring_case(pool: PgPool) {
        let alice = create(&pool, alice()).await.unwrap();
        for login in ["alice", "ALICE", "alice@example.com", "Alice@Example.Com"] {
            let found = credentials(&pool, login).await.unwrap().expect(login);
            assert_eq!(found.user, alice, "{login}");
            assert_eq!(found.password_hash, "$argon2id$stub");
        }
        for login in ["bob", "alice@example.org", "", "%"] {
            assert!(
                credentials(&pool, login).await.unwrap().is_none(),
                "{login}"
            );
        }
    }

    #[sqlx::test]
    async fn fold_login_lowers_the_way_credentials_match(pool: PgPool) {
        create(&pool, alice()).await.unwrap();
        for login in ["alice", "ALICE", "alİce", "ALİCE"] {
            assert!(
                credentials(&pool, login).await.unwrap().is_some(),
                "{login}"
            );
            assert_eq!(fold_login(&pool, login).await.unwrap(), "alice", "{login}");
        }
    }

    #[sqlx::test]
    async fn set_password_replaces_the_hash(pool: PgPool) {
        let alice = create(&pool, alice()).await.unwrap();
        set_password(&pool, alice.id, "$argon2id$new")
            .await
            .unwrap();
        assert_eq!(
            password_hash(&pool, alice.id).await.unwrap(),
            "$argon2id$new"
        );
    }

    #[sqlx::test]
    async fn update_changes_only_given_fields(pool: PgPool) {
        let alice = create(&pool, alice()).await.unwrap();
        let renamed = update(
            &pool,
            alice.id,
            Profile {
                display_name: Some("Alice A."),
                email: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(renamed.display_name, "Alice A.");
        assert_eq!(renamed.email, alice.email);

        let moved = update(
            &pool,
            alice.id,
            Profile {
                display_name: None,
                email: Some("a@example.org"),
            },
        )
        .await
        .unwrap();
        assert_eq!(moved.display_name, "Alice A.");
        assert_eq!(moved.email, "a@example.org");
        assert_eq!(find_by_username(&pool, "alice").await.unwrap(), Some(moved));
    }

    #[sqlx::test]
    async fn update_to_a_taken_email_is_refused(pool: PgPool) {
        let alice = create(&pool, alice()).await.unwrap();
        fixture(&pool, "bob").await;
        let err = update(
            &pool,
            alice.id,
            Profile {
                display_name: None,
                email: Some("BOB@example.com"),
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::EmailTaken), "{err:?}");
    }

    #[sqlx::test]
    async fn serializes_timestamps_as_rfc3339(pool: PgPool) {
        let alice = create(&pool, alice()).await.unwrap();
        let json = serde_json::to_value(&alice).unwrap();
        let created = json["created_at"].as_str().unwrap();
        assert_eq!(
            OffsetDateTime::parse(created, &time::format_description::well_known::Rfc3339).unwrap(),
            alice.created_at
        );
        assert!(json.get("password_hash").is_none());
    }

    #[sqlx::test]
    async fn existing_keeps_only_known_usernames(pool: PgPool) {
        fixture(&pool, "bob").await;
        fixture(&pool, "alice").await;
        sqlx::query("insert into owners (kind, name) values ('org', 'acme')")
            .execute(&pool)
            .await
            .unwrap();
        let asked = ["bob", "acme", "nobody", "alice", "Alice"].map(str::to_owned);
        assert_eq!(existing(&pool, &asked).await.unwrap(), ["alice", "bob"]);
        assert_eq!(existing(&pool, &[]).await.unwrap(), Vec::<String>::new());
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
