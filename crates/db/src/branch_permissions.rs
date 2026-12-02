use kibotos_core::{Matcher, Restriction, Rule};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgConnection, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{Error, matcher, parse, unique_violation};

macro_rules! permission_columns {
    () => {
        "b.id, b.matcher, b.pattern, b.kind, b.created_at,
        coalesce((
            select array_agg(o.name order by o.name)
            from branch_permission_exemptions e join owners o on o.id = e.user_id
            where e.branch_permission_id = b.id
        ), '{}') as exempt"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = Restriction)]
pub struct BranchPermission {
    pub id: i64,
    pub matcher: Matcher,
    pub kind: Restriction,
    /// Usernames the restriction does not apply to
    pub exempt: Vec<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

impl FromRow<'_, PgRow> for BranchPermission {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get("id")?,
            matcher: matcher("matcher", row.try_get("matcher")?, row.try_get("pattern")?)?,
            kind: parse("kind", row.try_get("kind")?)?,
            exempt: row.try_get("exempt")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NewPermission<'a> {
    pub matcher: &'a Matcher,
    pub kind: Restriction,
    pub exempt: &'a [i64],
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PermissionPatch<'a> {
    pub matcher: Option<&'a Matcher>,
    pub kind: Option<Restriction>,
    pub exempt: Option<&'a [i64]>,
}

fn exists(err: sqlx::Error) -> Error {
    unique_violation(err, |constraint| {
        (constraint == "branch_permissions_rule_key").then_some(Error::RestrictionExists)
    })
}

pub async fn rules(
    conn: &mut PgConnection,
    repo_id: i64,
    user: Option<i64>,
) -> Result<Vec<Rule>, Error> {
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "select b.matcher, b.pattern, b.kind, exists (
            select 1 from branch_permission_exemptions e
            where e.branch_permission_id = b.id and e.user_id = $2
        )
        from branch_permissions b
        where b.repo_id = $1
        order by b.position, b.id",
    )
    .bind(repo_id)
    .bind(user)
    .fetch_all(conn)
    .await?;
    let rules = rows
        .into_iter()
        .map(|(kind, pattern, restriction, exempt)| {
            Ok(Rule {
                matcher: matcher("matcher", &kind, &pattern)?,
                kind: parse("kind", &restriction)?,
                exempt,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?;
    Ok(rules)
}

pub async fn list(conn: &mut PgConnection, repo_id: i64) -> Result<Vec<BranchPermission>, Error> {
    let permissions = sqlx::query_as(concat!(
        "select ",
        permission_columns!(),
        " from branch_permissions b where b.repo_id = $1 order by b.position, b.id"
    ))
    .bind(repo_id)
    .fetch_all(conn)
    .await?;
    Ok(permissions)
}

pub async fn get(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
) -> Result<Option<BranchPermission>, Error> {
    let permission = sqlx::query_as(concat!(
        "select ",
        permission_columns!(),
        " from branch_permissions b where b.repo_id = $1 and b.id = $2"
    ))
    .bind(repo_id)
    .bind(id)
    .fetch_optional(conn)
    .await?;
    Ok(permission)
}

pub async fn count(conn: &mut PgConnection, repo_id: i64) -> Result<i64, Error> {
    let (count,) = sqlx::query_as("select count(*) from branch_permissions where repo_id = $1")
        .bind(repo_id)
        .fetch_one(conn)
        .await?;
    Ok(count)
}

async fn exempt(conn: &mut PgConnection, id: i64, users: &[i64]) -> Result<(), Error> {
    sqlx::query("delete from branch_permission_exemptions where branch_permission_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "insert into branch_permission_exemptions (branch_permission_id, user_id)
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
    permission: NewPermission<'_>,
) -> Result<BranchPermission, Error> {
    let (id,): (i64,) = sqlx::query_as(
        "insert into branch_permissions (repo_id, matcher, pattern, kind, position)
        values ($1, $2, $3, $4,
            (select coalesce(max(position) + 1, 0) from branch_permissions where repo_id = $1))
        returning id",
    )
    .bind(repo_id)
    .bind(permission.matcher.kind())
    .bind(permission.matcher.value())
    .bind(permission.kind.as_str())
    .fetch_one(&mut *conn)
    .await
    .map_err(exists)?;
    exempt(&mut *conn, id, permission.exempt).await?;
    get(conn, repo_id, id)
        .await?
        .ok_or(Error::Sqlx(sqlx::Error::RowNotFound))
}

pub async fn update(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
    patch: PermissionPatch<'_>,
) -> Result<Option<BranchPermission>, Error> {
    let found: Option<(i64,)> = sqlx::query_as(
        "update branch_permissions set
            matcher = coalesce($3, matcher),
            pattern = coalesce($4, pattern),
            kind = coalesce($5, kind)
        where repo_id = $1 and id = $2
        returning id",
    )
    .bind(repo_id)
    .bind(id)
    .bind(patch.matcher.map(Matcher::kind))
    .bind(patch.matcher.map(Matcher::value))
    .bind(patch.kind.map(Restriction::as_str))
    .fetch_optional(&mut *conn)
    .await
    .map_err(exists)?;
    if found.is_none() {
        return Ok(None);
    }
    if let Some(users) = patch.exempt {
        exempt(&mut *conn, id, users).await?;
    }
    get(conn, repo_id, id).await
}

pub async fn delete(conn: &mut PgConnection, repo_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from branch_permissions where repo_id = $1 and id = $2")
        .bind(repo_id)
        .bind(id)
        .execute(conn)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn reorder(
    conn: &mut PgConnection,
    repo_id: i64,
    ids: &[i64],
) -> Result<Option<Vec<BranchPermission>>, Error> {
    let current: Vec<(i64,)> =
        sqlx::query_as("select id from branch_permissions where repo_id = $1 order by id")
            .bind(repo_id)
            .fetch_all(&mut *conn)
            .await?;
    let mut wanted = ids.to_vec();
    wanted.sort_unstable();
    if current.into_iter().map(|(id,)| id).ne(wanted) {
        return Ok(None);
    }
    sqlx::query(
        "update branch_permissions b set position = o.n::integer - 1
        from unnest($2::bigint[]) with ordinality as o (id, n)
        where b.repo_id = $1 and b.id = o.id",
    )
    .bind(repo_id)
    .bind(ids)
    .execute(&mut *conn)
    .await?;
    list(conn, repo_id).await.map(Some)
}

#[cfg(test)]
mod tests {
    use kibotos_core::{Role, Visibility};
    use sqlx::PgPool;

    use super::*;
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::{User, fixture};

    async fn repo(pool: &PgPool, owner: &User, name: &str) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name,
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap()
    }

    async fn add(
        conn: &mut PgConnection,
        repo: &Repo,
        matcher: Matcher,
        kind: Restriction,
        exempt: &[i64],
    ) -> Result<BranchPermission, Error> {
        create(
            conn,
            repo.id,
            NewPermission {
                matcher: &matcher,
                kind,
                exempt,
            },
        )
        .await
    }

    fn main() -> Matcher {
        Matcher::Branch("main".into())
    }

    #[sqlx::test]
    async fn rules_flag_exemptions_for_the_given_user_only(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let other = repo(&pool, &alice, "other").await;
        let mut conn = pool.acquire().await.unwrap();
        add(
            &mut conn,
            &kibotos,
            main(),
            Restriction::ReadOnly,
            &[carol.id, bob.id],
        )
        .await
        .unwrap();
        add(
            &mut conn,
            &kibotos,
            Matcher::Any,
            Restriction::NoDeletes,
            &[],
        )
        .await
        .unwrap();
        add(&mut conn, &other, main(), Restriction::ReadOnly, &[])
            .await
            .unwrap();

        let exempt = |user: Option<i64>| {
            let pool = pool.clone();
            async move {
                let mut conn = pool.acquire().await.unwrap();
                rules(&mut conn, kibotos.id, user)
                    .await
                    .unwrap()
                    .into_iter()
                    .map(|rule| (rule.matcher, rule.kind, rule.exempt))
                    .collect::<Vec<_>>()
            }
        };
        assert_eq!(
            exempt(Some(carol.id)).await,
            [
                (main(), Restriction::ReadOnly, true),
                (Matcher::Any, Restriction::NoDeletes, false)
            ]
        );
        assert_eq!(
            exempt(Some(alice.id)).await,
            [
                (main(), Restriction::ReadOnly, false),
                (Matcher::Any, Restriction::NoDeletes, false)
            ]
        );
        assert_eq!(exempt(None).await, exempt(Some(alice.id)).await);
        let listed = list(&mut conn, kibotos.id).await.unwrap();
        assert_eq!(listed[0].exempt, ["bob", "carol"]);
        assert_eq!(listed[1].exempt, Vec::<String>::new());
    }

    #[sqlx::test]
    async fn the_same_matcher_and_kind_exist_once_per_repo(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let other = repo(&pool, &alice, "other").await;
        let mut conn = pool.acquire().await.unwrap();
        add(&mut conn, &kibotos, main(), Restriction::ReadOnly, &[])
            .await
            .unwrap();
        let err = add(&mut conn, &kibotos, main(), Restriction::ReadOnly, &[])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::RestrictionExists), "{err:?}");
        add(&mut conn, &kibotos, main(), Restriction::NoDeletes, &[])
            .await
            .unwrap();
        let pattern = add(
            &mut conn,
            &kibotos,
            Matcher::Pattern("main".into()),
            Restriction::ReadOnly,
            &[],
        )
        .await
        .unwrap();
        add(&mut conn, &other, main(), Restriction::ReadOnly, &[])
            .await
            .unwrap();

        let err = update(
            &mut conn,
            kibotos.id,
            pattern.id,
            PermissionPatch {
                matcher: Some(&main()),
                ..PermissionPatch::default()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::RestrictionExists), "{err:?}");
        assert_eq!(count(&mut conn, kibotos.id).await.unwrap(), 3);
    }

    #[sqlx::test]
    async fn update_replaces_the_exempt_set_only_when_given(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let mut conn = pool.acquire().await.unwrap();
        let made = add(
            &mut conn,
            &kibotos,
            main(),
            Restriction::ReadOnly,
            &[bob.id],
        )
        .await
        .unwrap();
        let kept = update(
            &mut conn,
            kibotos.id,
            made.id,
            PermissionPatch {
                kind: Some(Restriction::FastForwardOnly),
                ..PermissionPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (kept.kind, kept.exempt.as_slice()),
            (Restriction::FastForwardOnly, ["bob".to_owned()].as_slice())
        );
        let cleared = update(
            &mut conn,
            kibotos.id,
            made.id,
            PermissionPatch {
                exempt: Some(&[]),
                ..PermissionPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(cleared.exempt, Vec::<String>::new());
        assert_eq!(cleared.matcher, main());

        let other = repo(&pool, &alice, "other").await;
        assert_eq!(
            update(&mut conn, other.id, made.id, PermissionPatch::default())
                .await
                .unwrap(),
            None,
            "an id from another repo is not found"
        );
        assert!(!delete(&mut conn, other.id, made.id).await.unwrap());
        assert!(delete(&mut conn, kibotos.id, made.id).await.unwrap());
        assert_eq!(get(&mut conn, kibotos.id, made.id).await.unwrap(), None);
    }

    #[sqlx::test]
    async fn reorder_takes_exactly_the_current_ids(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        let mut conn = pool.acquire().await.unwrap();
        let mut ids = Vec::new();
        for kind in [
            Restriction::ReadOnly,
            Restriction::NoDeletes,
            Restriction::PullRequestOnly,
        ] {
            ids.push(
                add(&mut conn, &kibotos, main(), kind, &[])
                    .await
                    .unwrap()
                    .id,
            );
        }
        let order = |list: &[BranchPermission]| list.iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(order(&list(&mut conn, kibotos.id).await.unwrap()), ids);

        let wanted = [ids[2], ids[0], ids[1]];
        let moved = reorder(&mut conn, kibotos.id, &wanted)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(order(&moved), wanted);
        let kinds: Vec<Restriction> = rules(&mut conn, kibotos.id, None)
            .await
            .unwrap()
            .into_iter()
            .map(|rule| rule.kind)
            .collect();
        assert_eq!(
            kinds,
            [
                Restriction::PullRequestOnly,
                Restriction::ReadOnly,
                Restriction::NoDeletes
            ]
        );
        let appended = add(
            &mut conn,
            &kibotos,
            main(),
            Restriction::FastForwardOnly,
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            order(&list(&mut conn, kibotos.id).await.unwrap()).last(),
            Some(&appended.id),
            "new rules go last"
        );

        let all = [ids[0], ids[1], ids[2], appended.id];
        for bad in [
            &all[..3],
            &[all[0], all[0], all[1], all[2]][..],
            &[all[0], all[1], all[2], appended.id, 999][..],
        ] {
            assert_eq!(reorder(&mut conn, kibotos.id, bad).await.unwrap(), None);
        }
        assert_eq!(
            order(&list(&mut conn, kibotos.id).await.unwrap()),
            [ids[2], ids[0], ids[1], appended.id],
            "a refused order changes nothing"
        );
    }

    #[sqlx::test]
    async fn deleting_a_repo_or_user_cascades_and_the_schema_checks_matchers(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let kibotos = repo(&pool, &alice, "kibotos").await;
        sqlx::query("insert into collaborators (repo_id, user_id, role) values ($1, $2, $3)")
            .bind(kibotos.id)
            .bind(bob.id)
            .bind(Role::Developer.as_str())
            .execute(&pool)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let made = add(
            &mut conn,
            &kibotos,
            main(),
            Restriction::ReadOnly,
            &[bob.id],
        )
        .await
        .unwrap();
        sqlx::query("delete from users where id = $1")
            .bind(bob.id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            get(&mut conn, kibotos.id, made.id)
                .await
                .unwrap()
                .unwrap()
                .exempt,
            Vec::<String>::new()
        );
        for sql in [
            "insert into branch_permissions (repo_id, matcher, pattern, kind) values ($1, 'any', 'x', 'read_only')",
            "insert into branch_permissions (repo_id, matcher, pattern, kind) values ($1, 'branch', '', 'read_only')",
            "insert into branch_permissions (repo_id, matcher, pattern, kind) values ($1, 'glob', 'x', 'read_only')",
            "insert into branch_permissions (repo_id, matcher, pattern, kind) values ($1, 'branch', 'x', 'no_rewrites')",
            "insert into branch_permissions (repo_id, matcher, pattern, kind) values ($1, 'pattern', repeat('a', 256), 'read_only')",
        ] {
            let err = sqlx::query(sql)
                .bind(kibotos.id)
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
        repos::delete(&mut conn, kibotos.id).await.unwrap();
        let (left,): (i64,) = sqlx::query_as("select count(*) from branch_permissions")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }
}
