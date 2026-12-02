use kibotos_core::{Condition, Matcher};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgConnection, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{Error, matcher};

macro_rules! condition_columns {
    () => {
        "d.id, d.source_matcher, d.source_pattern, d.target_matcher, d.target_pattern,
        d.required_approvals, d.created_at,
        coalesce((
            select array_agg(o.name order by o.name)
            from default_reviewer_users du join owners o on o.id = du.user_id
            where du.default_reviewer_id = d.id
        ), '{}') as reviewers"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ReviewerCondition {
    pub id: i64,
    pub source: Matcher,
    pub target: Matcher,
    /// Usernames, at most 20
    pub reviewers: Vec<String>,
    #[schema(minimum = 0, maximum = 20)]
    pub required_approvals: u8,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

fn approvals(value: i32) -> Result<u8, sqlx::Error> {
    u8::try_from(value).map_err(|err| sqlx::Error::ColumnDecode {
        index: "required_approvals".to_owned(),
        source: Box::new(err),
    })
}

impl FromRow<'_, PgRow> for ReviewerCondition {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            source: matcher(
                "source_matcher",
                row.try_get("source_matcher")?,
                row.try_get("source_pattern")?,
            )?,
            target: matcher(
                "target_matcher",
                row.try_get("target_matcher")?,
                row.try_get("target_pattern")?,
            )?,
            reviewers: row.try_get("reviewers")?,
            required_approvals: approvals(row.try_get("required_approvals")?)?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewCondition<'a> {
    pub source: &'a Matcher,
    pub target: &'a Matcher,
    pub reviewers: &'a [i64],
    pub required: u8,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ConditionPatch<'a> {
    pub source: Option<&'a Matcher>,
    pub target: Option<&'a Matcher>,
    pub reviewers: Option<&'a [i64]>,
    pub required: Option<u8>,
}

pub async fn conditions(conn: &mut PgConnection, repo_id: i64) -> Result<Vec<Condition>, Error> {
    let rows: Vec<(String, String, String, String, i32, Vec<String>)> = sqlx::query_as(
        "select d.source_matcher, d.source_pattern, d.target_matcher, d.target_pattern,
            d.required_approvals,
            coalesce((
                select array_agg(o.name order by o.name)
                from default_reviewer_users du
                join users u on u.id = du.user_id
                join owners o on o.id = u.id
                where du.default_reviewer_id = d.id
                    and (r.visibility = 'public' or r.owner_id = u.id or u.is_admin
                        or exists (select 1 from collaborators c
                            where c.repo_id = r.id and c.user_id = u.id))
            ), '{}')
        from default_reviewers d join repos r on r.id = d.repo_id
        where d.repo_id = $1
        order by d.id",
    )
    .bind(repo_id)
    .fetch_all(conn)
    .await?;
    let conditions = rows
        .into_iter()
        .map(
            |(source_kind, source, target_kind, target, required, reviewers)| {
                Ok(Condition {
                    source: matcher("source_matcher", &source_kind, &source)?,
                    target: matcher("target_matcher", &target_kind, &target)?,
                    reviewers,
                    required: approvals(required)?,
                })
            },
        )
        .collect::<Result<_, sqlx::Error>>()?;
    Ok(conditions)
}

pub async fn list(conn: &mut PgConnection, repo_id: i64) -> Result<Vec<ReviewerCondition>, Error> {
    let conditions = sqlx::query_as(concat!(
        "select ",
        condition_columns!(),
        " from default_reviewers d where d.repo_id = $1 order by d.id"
    ))
    .bind(repo_id)
    .fetch_all(conn)
    .await?;
    Ok(conditions)
}

pub async fn get(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
) -> Result<Option<ReviewerCondition>, Error> {
    let condition = sqlx::query_as(concat!(
        "select ",
        condition_columns!(),
        " from default_reviewers d where d.repo_id = $1 and d.id = $2"
    ))
    .bind(repo_id)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(condition)
}

pub async fn count(conn: &mut PgConnection, repo_id: i64) -> Result<i64, Error> {
    let (count,) = sqlx::query_as("select count(*) from default_reviewers where repo_id = $1")
        .bind(repo_id)
        .fetch_one(conn)
        .await?;
    Ok(count)
}

async fn assign(conn: &mut PgConnection, id: i64, users: &[i64]) -> Result<(), Error> {
    sqlx::query("delete from default_reviewer_users where default_reviewer_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "insert into default_reviewer_users (default_reviewer_id, user_id)
        select $1, unnest($2::bigint[]) on conflict do nothing",
    )
    .bind(id)
    .bind(users)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn create(
    conn: &mut PgConnection,
    repo_id: i64,
    condition: NewCondition<'_>,
) -> Result<ReviewerCondition, Error> {
    let (id,): (i64,) = sqlx::query_as(
        "insert into default_reviewers
            (repo_id, source_matcher, source_pattern, target_matcher, target_pattern, required_approvals)
        values ($1, $2, $3, $4, $5, $6)
        returning id",
    )
    .bind(repo_id)
    .bind(condition.source.kind())
    .bind(condition.source.value())
    .bind(condition.target.kind())
    .bind(condition.target.value())
    .bind(i32::from(condition.required))
    .fetch_one(&mut *conn)
    .await?;
    assign(&mut *conn, id, condition.reviewers).await?;
    get(conn, repo_id, id)
        .await?
        .ok_or(Error::Sqlx(sqlx::Error::RowNotFound))
}

pub async fn update(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
    patch: ConditionPatch<'_>,
) -> Result<Option<ReviewerCondition>, Error> {
    let found: Option<(i64,)> = sqlx::query_as(
        "update default_reviewers set
            source_matcher = coalesce($3, source_matcher),
            source_pattern = coalesce($4, source_pattern),
            target_matcher = coalesce($5, target_matcher),
            target_pattern = coalesce($6, target_pattern),
            required_approvals = coalesce($7, required_approvals)
        where repo_id = $1 and id = $2
        returning id",
    )
    .bind(repo_id)
    .bind(id)
    .bind(patch.source.map(Matcher::kind))
    .bind(patch.source.map(Matcher::value))
    .bind(patch.target.map(Matcher::kind))
    .bind(patch.target.map(Matcher::value))
    .bind(patch.required.map(i32::from))
    .fetch_optional(&mut *conn)
    .await?;
    if found.is_none() {
        return Ok(None);
    }
    if let Some(users) = patch.reviewers {
        assign(&mut *conn, id, users).await?;
    }
    get(conn, repo_id, id).await
}

pub async fn delete(conn: &mut PgConnection, repo_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from default_reviewers where repo_id = $1 and id = $2")
        .bind(repo_id)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use kibotos_core::{Role, Visibility};
    use sqlx::PgPool;

    use super::*;
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::{User, fixture};

    async fn repo(pool: &PgPool, owner: &User, visibility: Visibility) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name: visibility.as_str(),
                description: "",
                visibility,
            },
        )
        .await
        .unwrap()
    }

    async fn collaborate(pool: &PgPool, repo: &Repo, user: &User) {
        sqlx::query("insert into collaborators (repo_id, user_id, role) values ($1, $2, $3)")
            .bind(repo.id)
            .bind(user.id)
            .bind(Role::Reporter.as_str())
            .execute(pool)
            .await
            .unwrap();
    }

    fn main() -> Matcher {
        Matcher::Branch("main".into())
    }

    async fn add(conn: &mut PgConnection, repo: &Repo, reviewers: &[i64]) -> ReviewerCondition {
        create(
            conn,
            repo.id,
            NewCondition {
                source: &Matcher::Any,
                target: &main(),
                reviewers,
                required: 1,
            },
        )
        .await
        .unwrap()
    }

    #[sqlx::test]
    async fn conditions_name_only_reviewers_who_can_still_read(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let root = fixture(&pool, "root").await;
        sqlx::query("update users set is_admin = true where id = $1")
            .bind(root.id)
            .execute(&pool)
            .await
            .unwrap();
        let private = repo(&pool, &alice, Visibility::Private).await;
        let public = repo(&pool, &alice, Visibility::Public).await;
        collaborate(&pool, &private, &bob).await;
        let mut conn = pool.acquire().await.unwrap();
        let everyone = [alice.id, bob.id, carol.id, root.id];
        let made = add(&mut conn, &private, &everyone).await;
        assert_eq!(made.reviewers, ["alice", "bob", "carol", "root"]);
        assert_eq!(
            (made.source.clone(), made.target.clone()),
            (Matcher::Any, main())
        );
        add(&mut conn, &public, &everyone).await;

        let readers = |repo: Repo| {
            let pool = pool.clone();
            async move {
                let mut conn = pool.acquire().await.unwrap();
                conditions(&mut conn, repo.id).await.unwrap()
            }
        };
        assert_eq!(
            readers(private.clone()).await,
            [Condition {
                source: Matcher::Any,
                target: main(),
                reviewers: vec!["alice".into(), "bob".into(), "root".into()],
                required: 1,
            }]
        );
        assert_eq!(
            readers(public).await[0].reviewers,
            ["alice", "bob", "carol", "root"]
        );
        assert_eq!(
            list(&mut conn, private.id).await.unwrap()[0].reviewers,
            ["alice", "bob", "carol", "root"],
            "the settings list keeps everyone configured"
        );
    }

    #[sqlx::test]
    async fn update_keeps_unsent_fields_and_stays_inside_its_repo(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let private = repo(&pool, &alice, Visibility::Private).await;
        let public = repo(&pool, &alice, Visibility::Public).await;
        let mut conn = pool.acquire().await.unwrap();
        let made = add(&mut conn, &private, &[alice.id]).await;
        let release = Matcher::Pattern("release/*".into());
        let changed = update(
            &mut conn,
            private.id,
            made.id,
            ConditionPatch {
                source: Some(&release),
                reviewers: Some(&[bob.id, alice.id]),
                required: Some(2),
                ..ConditionPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (
                &changed.source,
                &changed.target,
                changed.reviewers.as_slice(),
                changed.required_approvals
            ),
            (
                &release,
                &main(),
                ["alice".to_owned(), "bob".to_owned()].as_slice(),
                2
            )
        );
        let back = update(
            &mut conn,
            private.id,
            made.id,
            ConditionPatch {
                source: Some(&Matcher::Any),
                ..ConditionPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!((back.source, back.reviewers.len()), (Matcher::Any, 2));

        assert_eq!(
            update(&mut conn, public.id, made.id, ConditionPatch::default())
                .await
                .unwrap(),
            None
        );
        assert!(!delete(&mut conn, public.id, made.id).await.unwrap());
        assert_eq!(count(&mut conn, private.id).await.unwrap(), 1);
        assert!(delete(&mut conn, private.id, made.id).await.unwrap());
        assert_eq!(get(&mut conn, private.id, made.id).await.unwrap(), None);
        assert_eq!(count(&mut conn, private.id).await.unwrap(), 0);
    }

    #[sqlx::test]
    async fn the_schema_checks_matchers_and_the_approval_cap(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let private = repo(&pool, &alice, Visibility::Private).await;
        for sql in [
            "insert into default_reviewers (repo_id, source_matcher, source_pattern) values ($1, 'any', 'x')",
            "insert into default_reviewers (repo_id, target_matcher, target_pattern) values ($1, 'branch', '')",
            "insert into default_reviewers (repo_id, required_approvals) values ($1, 21)",
            "insert into default_reviewers (repo_id, required_approvals) values ($1, -1)",
        ] {
            let err = sqlx::query(sql)
                .bind(private.id)
                .execute(&pool)
                .await
                .expect_err(sql);
            assert!(
                matches!(
                    err.as_database_error()
                        .map(sqlx::error::DatabaseError::kind),
                    Some(sqlx::error::ErrorKind::CheckViolation)
                ),
                "{sql}: {err}"
            );
        }
        sqlx::query("insert into default_reviewers (repo_id) values ($1)")
            .bind(private.id)
            .execute(&pool)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let listed = list(&mut conn, private.id).await.unwrap();
        assert_eq!(
            (
                &listed[0].source,
                &listed[0].target,
                listed[0].required_approvals
            ),
            (&Matcher::Any, &Matcher::Any, 0),
            "defaults are any to any"
        );
    }
}
