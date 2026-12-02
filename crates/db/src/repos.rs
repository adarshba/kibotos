use kibotos_core::{Role, Rules, Visibility};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgConnection, PgPool, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::{Error, offset, parse, unique_violation};

pub const PAGE_SIZE: i64 = 50;

macro_rules! repo_columns {
    () => {
        "r.id, o.name as owner, r.name, r.description, r.visibility, r.default_branch, \
         r.created_at, r.updated_at, r.pushed_at"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Repo {
    pub id: i64,
    pub owner: String,
    pub name: String,
    pub description: String,
    #[sqlx(try_from = "String")]
    pub visibility: Visibility,
    pub default_branch: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(required = true)]
    pub pushed_at: Option<OffsetDateTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoAccess {
    pub repo: Repo,
    pub role: Option<Role>,
    pub open_issues: i64,
    pub open_pulls: i64,
    pub rules: Rules,
}

impl FromRow<'_, PgRow> for RepoAccess {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let role: Option<String> = row.try_get("role")?;
        let approvals: i32 = row.try_get("required_approvals")?;
        Ok(Self {
            repo: Repo::from_row(row)?,
            role: role.map(|role| parse("role", &role)).transpose()?,
            open_issues: row.try_get("open_issues")?,
            open_pulls: row.try_get("open_pulls")?,
            rules: Rules {
                required_approvals: u8::try_from(approvals).map_err(|err| {
                    sqlx::Error::ColumnDecode {
                        index: "required_approvals".to_owned(),
                        source: Box::new(err),
                    }
                })?,
                resolved_tasks: row.try_get("require_resolved_tasks")?,
                no_needs_work: row.try_get("require_no_needs_work")?,
                passing_ci: row.try_get("require_passing_ci")?,
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Member {
    pub username: String,
    pub display_name: String,
    #[sqlx(try_from = "String")]
    pub role: Role,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Reader {
    pub id: i64,
    pub username: String,
}

#[derive(Debug, Clone, Copy)]
pub struct NewRepo<'a> {
    pub owner_id: i64,
    pub name: &'a str,
    pub description: &'a str,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RepoPatch<'a> {
    pub description: Option<&'a str>,
    pub visibility: Option<Visibility>,
    pub rules: Option<Rules>,
}

pub async fn insert(conn: &mut PgConnection, repo: NewRepo<'_>) -> Result<Repo, Error> {
    sqlx::query_as(concat!(
        "with r as (
            insert into repos (owner_id, name, description, visibility)
            values ($1, $2, $3, $4)
            returning *
        )
        select ",
        repo_columns!(),
        " from r join owners o on o.id = r.owner_id"
    ))
    .bind(repo.owner_id)
    .bind(repo.name)
    .bind(repo.description)
    .bind(repo.visibility.as_str())
    .fetch_one(conn)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "repos_owner_id_name_key").then_some(Error::RepoExists)
        })
    })
}

pub async fn find(
    pool: &PgPool,
    owner: &str,
    name: &str,
    viewer: Option<i64>,
) -> Result<Option<RepoAccess>, Error> {
    let found = sqlx::query_as(concat!(
        "select ",
        repo_columns!(),
        ", repo_role(r.id, $3) as role,
        (select count(*) from issues i where i.repo_id = r.id and i.state = 'open') as open_issues,
        (select count(*) from pull_requests p where p.repo_id = r.id and p.state = 'open') as open_pulls,
        r.required_approvals, r.require_resolved_tasks, r.require_no_needs_work, r.require_passing_ci
        from repos r join owners o on o.id = r.owner_id
        where o.name = $1 and r.name = $2"
    ))
    .bind(owner)
    .bind(name)
    .bind(viewer)
    .fetch_optional(pool)
    .await?;
    Ok(found)
}

pub async fn by_id(pool: &PgPool, id: i64) -> Result<Option<Repo>, Error> {
    let repo = sqlx::query_as(concat!(
        "select ",
        repo_columns!(),
        " from repos r join owners o on o.id = r.owner_id where r.id = $1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(repo)
}

pub async fn list_for_user(pool: &PgPool, user_id: i64, page: i64) -> Result<Vec<Repo>, Error> {
    let repos = sqlx::query_as(concat!(
        "select ",
        repo_columns!(),
        " from repos r join owners o on o.id = r.owner_id
        where repo_grant(r.id, $1) is not null
        order by r.updated_at desc, r.id desc
        limit $2 offset $3"
    ))
    .bind(user_id)
    .bind(PAGE_SIZE)
    .bind(offset(page, PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    Ok(repos)
}

pub async fn list_visible(
    pool: &PgPool,
    viewer: Option<i64>,
    owner: Option<&str>,
    page: i64,
) -> Result<Vec<Repo>, Error> {
    let repos = sqlx::query_as(concat!(
        "select * from (
            select ",
        repo_columns!(),
        ", repo_role(r.id, $1) as role from repos r join owners o on o.id = r.owner_id
        ) r
        where (r.visibility = 'public' or r.role is not null) and ($4::text is null or r.owner = $4)
        order by r.updated_at desc, r.id desc
        limit $2 offset $3"
    ))
    .bind(viewer)
    .bind(PAGE_SIZE)
    .bind(offset(page, PAGE_SIZE))
    .bind(owner)
    .fetch_all(pool)
    .await?;
    Ok(repos)
}

pub async fn update(pool: &PgPool, id: i64, patch: RepoPatch<'_>) -> Result<Option<Repo>, Error> {
    let repo = sqlx::query_as(concat!(
        "with r as (
            update repos set
                description = coalesce($2, description),
                visibility = coalesce($3, visibility),
                required_approvals = coalesce($4, required_approvals),
                require_resolved_tasks = coalesce($5, require_resolved_tasks),
                require_no_needs_work = coalesce($6, require_no_needs_work),
                require_passing_ci = coalesce($7, require_passing_ci),
                updated_at = now()
            where id = $1
            returning *
        )
        select ",
        repo_columns!(),
        " from r join owners o on o.id = r.owner_id"
    ))
    .bind(id)
    .bind(patch.description)
    .bind(patch.visibility.map(Visibility::as_str))
    .bind(patch.rules.map(|rules| i32::from(rules.required_approvals)))
    .bind(patch.rules.map(|rules| rules.resolved_tasks))
    .bind(patch.rules.map(|rules| rules.no_needs_work))
    .bind(patch.rules.map(|rules| rules.passing_ci))
    .fetch_optional(pool)
    .await?;
    Ok(repo)
}

pub async fn record_push(pool: &PgPool, id: i64, head: &str) -> Result<(), Error> {
    sqlx::query(
        "update repos set pushed_at = now(), updated_at = now(), default_branch = $2 where id = $1",
    )
    .bind(id)
    .bind(head)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn transfer(
    conn: &mut PgConnection,
    id: i64,
    new_owner: i64,
) -> Result<Option<Repo>, Error> {
    sqlx::query("delete from team_repos where repo_id = $1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query_as(concat!(
        "with r as (
            update repos set owner_id = $2, updated_at = now() where id = $1 returning *
        )
        select ",
        repo_columns!(),
        " from r join owners o on o.id = r.owner_id"
    ))
    .bind(id)
    .bind(new_owner)
    .fetch_optional(conn)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "repos_owner_id_name_key").then_some(Error::RepoExists)
        })
    })
}

pub async fn lock(conn: &mut PgConnection, id: i64) -> Result<bool, Error> {
    let row: Option<(i64,)> = sqlx::query_as("select id from repos where id = $1 for update")
        .bind(id)
        .fetch_optional(conn)
        .await?;
    Ok(row.is_some())
}

pub async fn delete(conn: &mut PgConnection, id: i64) -> Result<(), Error> {
    sqlx::query("delete from repos where id = $1")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn next_number(conn: &mut PgConnection, repo_id: i64) -> Result<i64, Error> {
    let (number,) = sqlx::query_as(
        "update repos set next_number = next_number + 1 where id = $1 returning next_number - 1",
    )
    .bind(repo_id)
    .fetch_one(conn)
    .await?;
    Ok(number)
}

pub async fn members(pool: &PgPool, repo_id: i64) -> Result<Vec<Member>, Error> {
    let members = sqlx::query_as(
        "select * from (
            select o.name as username, u.display_name, repo_role($1, u.id) as role
            from users u join owners o on o.id = u.id
            where u.id in (
                select owner_id from repos where id = $1
                union select user_id from collaborators where repo_id = $1
                union select m.user_id from repos r join org_members m on m.org_id = r.owner_id
                    where r.id = $1
                union select tm.user_id from team_repos t join team_members tm on tm.team_id = t.team_id
                    where t.repo_id = $1
            )
        ) m
        order by m.role = 'owner' desc, m.username",
    )
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    Ok(members)
}

pub async fn collaborators(pool: &PgPool, repo_id: i64) -> Result<Vec<Member>, Error> {
    let collaborators = sqlx::query_as(
        "select o.name as username, u.display_name, c.role
        from collaborators c join users u on u.id = c.user_id join owners o on o.id = u.id
        where c.repo_id = $1
        order by o.name",
    )
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    Ok(collaborators)
}

pub async fn set_collaborator(
    pool: &PgPool,
    repo_id: i64,
    user_id: i64,
    role: Role,
) -> Result<Member, Error> {
    let member = sqlx::query_as(
        "with c as (
            insert into collaborators (repo_id, user_id, role) values ($1, $2, $3)
            on conflict (repo_id, user_id) do update set role = excluded.role
            returning user_id, role
        )
        select o.name as username, u.display_name, c.role
        from c join users u on u.id = c.user_id join owners o on o.id = u.id",
    )
    .bind(repo_id)
    .bind(user_id)
    .bind(role.as_str())
    .fetch_one(pool)
    .await?;
    Ok(member)
}

pub async fn remove_collaborator(pool: &PgPool, repo_id: i64, user_id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from collaborators where repo_id = $1 and user_id = $2")
        .bind(repo_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn readers(
    conn: &mut PgConnection,
    repo_id: i64,
    usernames: &[String],
) -> Result<Vec<Reader>, Error> {
    let readers = sqlx::query_as(
        "select u.id, o.name as username
        from repos r
        cross join users u
        join owners o on o.id = u.id
        where r.id = $1 and o.name = any($2)
            and (r.visibility = 'public' or repo_role(r.id, u.id) is not null)
        order by username",
    )
    .bind(repo_id)
    .bind(usernames)
    .fetch_all(conn)
    .await?;
    Ok(readers)
}

pub async fn named(conn: &mut PgConnection, usernames: &[String]) -> Result<Vec<Reader>, Error> {
    let users = sqlx::query_as(
        "select u.id, o.name as username from users u join owners o on o.id = u.id
        where o.name = any($1) order by username",
    )
    .bind(usernames)
    .fetch_all(conn)
    .await?;
    Ok(users)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users::{User, fixture};

    async fn repo(pool: &PgPool, owner: &User, name: &str, visibility: Visibility) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name,
                description: "",
                visibility,
            },
        )
        .await
        .unwrap()
    }

    async fn collaborate(pool: &PgPool, repo: &Repo, user: &User, role: Role) {
        sqlx::query("insert into collaborators (repo_id, user_id, role) values ($1, $2, $3)")
            .bind(repo.id)
            .bind(user.id)
            .bind(role.as_str())
            .execute(pool)
            .await
            .unwrap();
    }

    async fn make_admin(pool: &PgPool, user: &User) {
        sqlx::query("update users set is_admin = true where id = $1")
            .bind(user.id)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn role_of(pool: &PgPool, repo: &Repo, viewer: Option<&User>) -> Option<Role> {
        find(pool, &repo.owner, &repo.name, viewer.map(|user| user.id))
            .await
            .unwrap()
            .unwrap()
            .role
    }

    fn names(repos: &[Repo]) -> Vec<&str> {
        repos.iter().map(|repo| repo.name.as_str()).collect()
    }

    #[sqlx::test]
    async fn insert_returns_the_repo_with_its_owner(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let mut conn = pool.acquire().await.unwrap();
        let created = insert(
            &mut conn,
            NewRepo {
                owner_id: alice.id,
                name: "kibotos",
                description: "forge",
                visibility: Visibility::Public,
            },
        )
        .await
        .unwrap();
        assert_eq!(created.owner, "alice");
        assert_eq!(created.name, "kibotos");
        assert_eq!(created.description, "forge");
        assert_eq!(created.visibility, Visibility::Public);
        assert_eq!(created.default_branch, "main");
        assert_eq!(created.pushed_at, None);
        let found = find(&pool, "alice", "kibotos", None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.repo, created);
    }

    #[sqlx::test]
    async fn names_are_unique_per_owner(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        repo(&pool, &alice, "kibotos", Visibility::Private).await;
        let mut conn = pool.acquire().await.unwrap();
        let err = insert(
            &mut conn,
            NewRepo {
                owner_id: alice.id,
                name: "kibotos",
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::RepoExists), "{err:?}");
        repo(&pool, &bob, "kibotos", Visibility::Private).await;
    }

    #[sqlx::test]
    async fn find_missing_is_none(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        repo(&pool, &alice, "kibotos", Visibility::Private).await;
        assert!(find(&pool, "alice", "other", None).await.unwrap().is_none());
        assert!(find(&pool, "bob", "kibotos", None).await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn role_comes_from_ownership_admin_or_collaboration(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let root = fixture(&pool, "root").await;
        make_admin(&pool, &root).await;
        let repo = repo(&pool, &alice, "kibotos", Visibility::Private).await;
        collaborate(&pool, &repo, &bob, Role::Developer).await;

        assert_eq!(role_of(&pool, &repo, Some(&alice)).await, Some(Role::Owner));
        assert_eq!(role_of(&pool, &repo, Some(&root)).await, Some(Role::Owner));
        assert_eq!(
            role_of(&pool, &repo, Some(&bob)).await,
            Some(Role::Developer)
        );
        assert_eq!(role_of(&pool, &repo, Some(&carol)).await, None);
        assert_eq!(role_of(&pool, &repo, None).await, None);
    }

    #[sqlx::test]
    async fn list_for_user_holds_owned_and_shared_repos_newest_first(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        repo(&pool, &alice, "old", Visibility::Private).await;
        let shared = repo(&pool, &bob, "shared", Visibility::Private).await;
        repo(&pool, &bob, "unrelated", Visibility::Public).await;
        repo(&pool, &alice, "new", Visibility::Public).await;
        collaborate(&pool, &shared, &alice, Role::Reporter).await;

        let listed = list_for_user(&pool, alice.id, 1).await.unwrap();
        assert_eq!(names(&listed), ["new", "shared", "old"]);
        assert_eq!(
            list_for_user(&pool, alice.id, 2).await.unwrap(),
            Vec::<Repo>::new()
        );
    }

    #[sqlx::test]
    async fn list_visible_shows_public_plus_private_with_a_role(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let root = fixture(&pool, "root").await;
        make_admin(&pool, &root).await;
        repo(&pool, &alice, "a-public", Visibility::Public).await;
        repo(&pool, &alice, "a-private", Visibility::Private).await;
        let shared = repo(&pool, &alice, "a-shared", Visibility::Private).await;
        collaborate(&pool, &shared, &bob, Role::Reporter).await;

        let anonymous = list_visible(&pool, None, None, 1).await.unwrap();
        assert_eq!(names(&anonymous), ["a-public"]);
        let as_bob = list_visible(&pool, Some(bob.id), None, 1).await.unwrap();
        assert_eq!(names(&as_bob), ["a-shared", "a-public"]);
        let as_alice = list_visible(&pool, Some(alice.id), None, 1).await.unwrap();
        assert_eq!(names(&as_alice), ["a-shared", "a-private", "a-public"]);
        let as_root = list_visible(&pool, Some(root.id), None, 1).await.unwrap();
        assert_eq!(names(&as_root), names(&as_alice));
    }

    #[sqlx::test]
    async fn lists_page_by_fifty(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        for n in 0..=PAGE_SIZE {
            repo(&pool, &alice, &format!("r{n}"), Visibility::Public).await;
        }
        let first = list_visible(&pool, None, None, 1).await.unwrap();
        let second = list_visible(&pool, None, None, 2).await.unwrap();
        assert_eq!(first.len(), 50);
        assert_eq!(names(&second), ["r0"]);
        assert_eq!(first[0].name, "r50");
        assert_eq!(list_for_user(&pool, alice.id, 2).await.unwrap().len(), 1);
    }

    #[sqlx::test]
    async fn update_changes_given_fields_and_bumps_updated_at(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = repo(&pool, &alice, "kibotos", Visibility::Private).await;

        let described = update(
            &pool,
            created.id,
            RepoPatch {
                description: Some("forge"),
                ..RepoPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(described.description, "forge");
        assert_eq!(described.visibility, Visibility::Private);
        assert!(described.updated_at > created.updated_at);

        let opened = update(
            &pool,
            created.id,
            RepoPatch {
                visibility: Some(Visibility::Public),
                ..RepoPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(opened.description, "forge");
        assert_eq!(opened.visibility, Visibility::Public);
        assert_eq!(
            update(&pool, created.id + 1, RepoPatch::default())
                .await
                .unwrap(),
            None
        );
    }

    #[sqlx::test]
    async fn record_push_sets_pushed_at_and_default_branch(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = repo(&pool, &alice, "kibotos", Visibility::Private).await;

        record_push(&pool, created.id, "trunk").await.unwrap();
        let pushed = find(&pool, "alice", "kibotos", None)
            .await
            .unwrap()
            .unwrap()
            .repo;
        assert_eq!(pushed.default_branch, "trunk");
        assert!(pushed.pushed_at.is_some());
        assert!(pushed.updated_at > created.updated_at);

        record_push(&pool, created.id, "trunk").await.unwrap();
        let again = find(&pool, "alice", "kibotos", None)
            .await
            .unwrap()
            .unwrap()
            .repo;
        assert_eq!(again.default_branch, "trunk");
        assert!(again.pushed_at > pushed.pushed_at);
    }

    #[sqlx::test]
    async fn record_push_on_a_deleted_repo_changes_nothing(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = repo(&pool, &alice, "kibotos", Visibility::Private).await;
        let mut conn = pool.acquire().await.unwrap();
        delete(&mut conn, created.id).await.unwrap();

        record_push(&pool, created.id, "main").await.unwrap();
        assert_eq!(
            list_visible(&pool, Some(alice.id), None, 1).await.unwrap(),
            Vec::<Repo>::new()
        );
    }

    #[sqlx::test]
    async fn lock_then_delete(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = repo(&pool, &alice, "kibotos", Visibility::Private).await;

        let mut tx = pool.begin().await.unwrap();
        assert!(lock(&mut tx, created.id).await.unwrap());
        delete(&mut tx, created.id).await.unwrap();
        tx.commit().await.unwrap();

        assert!(
            find(&pool, "alice", "kibotos", None)
                .await
                .unwrap()
                .is_none()
        );
        let mut conn = pool.acquire().await.unwrap();
        assert!(!lock(&mut conn, created.id).await.unwrap());
    }

    #[sqlx::test]
    async fn a_second_insert_of_one_name_waits_for_the_first(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let new = NewRepo {
            owner_id: alice.id,
            name: "kibotos",
            description: "",
            visibility: Visibility::Private,
        };
        let mut first = pool.begin().await.unwrap();
        insert(&mut first, new).await.unwrap();

        let pool2 = pool.clone();
        let second = tokio::spawn(async move {
            let mut conn = pool2.acquire().await.unwrap();
            insert(&mut conn, new).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            !second.is_finished(),
            "second insert must block on the first"
        );
        first.commit().await.unwrap();
        assert!(matches!(second.await.unwrap(), Err(Error::RepoExists)));
    }

    #[sqlx::test]
    async fn list_visible_narrows_to_one_owner(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        repo(&pool, &alice, "a-public", Visibility::Public).await;
        repo(&pool, &alice, "a-private", Visibility::Private).await;
        repo(&pool, &bob, "b-public", Visibility::Public).await;

        let alices = list_visible(&pool, None, Some("alice"), 1).await.unwrap();
        assert_eq!(names(&alices), ["a-public"]);
        let own = list_visible(&pool, Some(alice.id), Some("alice"), 1)
            .await
            .unwrap();
        assert_eq!(names(&own), ["a-private", "a-public"]);
        let nobody = list_visible(&pool, None, Some("nobody"), 1).await.unwrap();
        assert_eq!(nobody, Vec::<Repo>::new());
    }

    #[sqlx::test]
    async fn find_counts_open_issues(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = repo(&pool, &alice, "kibotos", Visibility::Public).await;
        let open_issues = || async {
            find(&pool, "alice", "kibotos", None)
                .await
                .unwrap()
                .unwrap()
                .open_issues
        };
        assert_eq!(open_issues().await, 0);
        for (number, state) in [(1, "open"), (2, "open"), (3, "closed")] {
            sqlx::query(
                "insert into issues (repo_id, number, title, state, closed_at) \
                 values ($1, $2, 't', $3, case when $3 = 'closed' then now() end)",
            )
            .bind(created.id)
            .bind(number)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        }
        assert_eq!(open_issues().await, 2);
    }

    #[sqlx::test]
    async fn merge_checks_and_open_pulls_come_with_access(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let created = repo(&pool, &alice, "kibotos", Visibility::Public).await;
        let access = || async {
            find(&pool, "alice", "kibotos", None)
                .await
                .unwrap()
                .unwrap()
        };
        assert_eq!(
            (access().await.rules, access().await.open_pulls),
            (Rules::default(), 0)
        );
        let rules = Rules {
            required_approvals: 2,
            resolved_tasks: true,
            no_needs_work: true,
            passing_ci: true,
        };
        update(
            &pool,
            created.id,
            RepoPatch {
                rules: Some(rules),
                ..RepoPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(access().await.rules, rules);
        update(&pool, created.id, RepoPatch::default())
            .await
            .unwrap();
        assert_eq!(access().await.rules, rules, "absent rules are kept");
        for (number, state) in [(1, "open"), (2, "declined")] {
            sqlx::query(
                "insert into pull_requests (repo_id, number, title, source_branch, target_branch, head_sha, state, closed_at) \
                 values ($1, $2, 't', $3, 'main', repeat('a', 40), $4, case when $4 = 'open' then null else now() end)",
            )
            .bind(created.id)
            .bind(number)
            .bind(format!("b{number}"))
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        }
        assert_eq!(access().await.open_pulls, 1);
        assert_eq!(
            by_id(&pool, created.id).await.unwrap(),
            Some(access().await.repo)
        );
        let err = sqlx::query("update repos set required_approvals = 6 where id = $1")
            .bind(created.id)
            .execute(&pool)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|db| db.constraint()),
            Some("repos_required_approvals_max")
        );
        assert_eq!(by_id(&pool, created.id + 1).await.unwrap(), None);
    }

    #[sqlx::test]
    async fn next_number_counts_up_per_repo(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let one = repo(&pool, &alice, "one", Visibility::Public).await;
        let two = repo(&pool, &alice, "two", Visibility::Public).await;
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(next_number(&mut conn, one.id).await.unwrap(), 1);
        assert_eq!(next_number(&mut conn, one.id).await.unwrap(), 2);
        assert_eq!(next_number(&mut conn, two.id).await.unwrap(), 1);
    }

    #[sqlx::test]
    async fn members_list_the_owner_first_then_collaborators_by_name(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let created = repo(&pool, &alice, "kibotos", Visibility::Private).await;
        collaborate(&pool, &created, &carol, Role::Reporter).await;

        let bob_member = set_collaborator(&pool, created.id, bob.id, Role::Reporter)
            .await
            .unwrap();
        assert_eq!(
            bob_member,
            Member {
                username: "bob".into(),
                display_name: String::new(),
                role: Role::Reporter
            }
        );
        let promoted = set_collaborator(&pool, created.id, bob.id, Role::Maintainer)
            .await
            .unwrap();
        assert_eq!(promoted.role, Role::Maintainer);
        let listed: Vec<(String, Role)> = members(&pool, created.id)
            .await
            .unwrap()
            .into_iter()
            .map(|member| (member.username, member.role))
            .collect();
        assert_eq!(
            listed,
            [
                ("alice".to_owned(), Role::Owner),
                ("bob".to_owned(), Role::Maintainer),
                ("carol".to_owned(), Role::Reporter),
            ]
        );
        assert_eq!(
            role_of(&pool, &created, Some(&bob)).await,
            Some(Role::Maintainer)
        );

        assert!(
            remove_collaborator(&pool, created.id, bob.id)
                .await
                .unwrap()
        );
        assert!(
            !remove_collaborator(&pool, created.id, bob.id)
                .await
                .unwrap()
        );
        assert_eq!(role_of(&pool, &created, Some(&bob)).await, None);
        assert_eq!(members(&pool, created.id).await.unwrap().len(), 2);
    }
}
