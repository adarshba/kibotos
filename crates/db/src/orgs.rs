use kibotos_core::Role;
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgConnection, PgPool, Row};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::repos::Member;
use crate::{Error, parse, unique_violation};

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Org {
    #[serde(skip)]
    pub id: i64,
    pub name: String,
    pub display_name: String,
    pub description: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgAccess {
    pub org: Org,
    pub role: Option<Role>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserOrg {
    pub org: Org,
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum OwnerKind {
    User,
    Org,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Owner {
    #[serde(skip)]
    pub id: i64,
    pub kind: OwnerKind,
    pub name: String,
    pub display_name: String,
    pub description: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// Your role in the organization; null for users and outsiders
    #[schema(required = true)]
    pub role: Option<Role>,
}

#[derive(Debug, Clone, Copy)]
pub struct NewOrg<'a> {
    pub name: &'a str,
    pub display_name: &'a str,
    pub description: &'a str,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OrgPatch<'a> {
    pub display_name: Option<&'a str>,
    pub description: Option<&'a str>,
}

fn role(row: &PgRow) -> sqlx::Result<Option<Role>> {
    let role: Option<String> = row.try_get("role")?;
    role.map(|role| parse("role", &role)).transpose()
}

impl FromRow<'_, PgRow> for OrgAccess {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        Ok(Self {
            org: Org::from_row(row)?,
            role: role(row)?,
        })
    }
}

impl FromRow<'_, PgRow> for UserOrg {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let role: String = row.try_get("role")?;
        Ok(Self {
            org: Org::from_row(row)?,
            role: parse("role", &role)?,
        })
    }
}

impl FromRow<'_, PgRow> for Owner {
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let kind: String = row.try_get("kind")?;
        Ok(Self {
            id: row.try_get("id")?,
            kind: if kind == "org" {
                OwnerKind::Org
            } else {
                OwnerKind::User
            },
            name: row.try_get("name")?,
            display_name: row.try_get("display_name")?,
            description: row.try_get("description")?,
            created_at: row.try_get("created_at")?,
            role: role(row)?,
        })
    }
}

macro_rules! org_columns {
    () => {
        "g.id, o.name, g.display_name, g.description, g.created_at"
    };
}

pub async fn create(pool: &PgPool, org: NewOrg<'_>, owner: i64) -> Result<Org, Error> {
    let mut tx = pool.begin().await?;
    let created: Org = sqlx::query_as(concat!(
        "with o as (
            insert into owners (kind, name) values ('org', $1) returning id, name
        ), g as (
            insert into orgs (id, display_name, description)
            select id, $2, $3 from o
            returning *
        )
        select ",
        org_columns!(),
        " from g join o on o.id = g.id"
    ))
    .bind(org.name)
    .bind(org.display_name)
    .bind(org.description)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| {
        unique_violation(err, |constraint| {
            (constraint == "owners_name_key").then_some(Error::NameTaken)
        })
    })?;
    sqlx::query("insert into org_members (org_id, user_id, role) values ($1, $2, 'owner')")
        .bind(created.id)
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(created)
}

pub async fn find(
    pool: &PgPool,
    name: &str,
    viewer: Option<i64>,
) -> Result<Option<OrgAccess>, Error> {
    let found = sqlx::query_as(concat!(
        "select ",
        org_columns!(),
        ", org_role(g.id, $2) as role
        from orgs g join owners o on o.id = g.id where o.name = $1"
    ))
    .bind(name)
    .bind(viewer)
    .fetch_optional(pool)
    .await?;
    Ok(found)
}

pub async fn owner(pool: &PgPool, name: &str, viewer: Option<i64>) -> Result<Option<Owner>, Error> {
    let found = sqlx::query_as(
        "select o.id, o.kind, o.name, coalesce(u.display_name, g.display_name, '') as display_name,
            coalesce(g.description, '') as description, o.created_at,
            case when o.kind = 'org' then org_role(o.id, $2) end as role
        from owners o
        left join users u on u.id = o.id
        left join orgs g on g.id = o.id
        where o.name = $1",
    )
    .bind(name)
    .bind(viewer)
    .fetch_optional(pool)
    .await?;
    Ok(found)
}

pub async fn update(pool: &PgPool, id: i64, patch: OrgPatch<'_>) -> Result<Org, Error> {
    let org = sqlx::query_as(concat!(
        "with g as (
            update orgs set
                display_name = coalesce($2, display_name),
                description = coalesce($3, description)
            where id = $1
            returning *
        )
        select ",
        org_columns!(),
        " from g join owners o on o.id = g.id"
    ))
    .bind(id)
    .bind(patch.display_name)
    .bind(patch.description)
    .fetch_one(pool)
    .await?;
    Ok(org)
}

pub async fn members(pool: &PgPool, org_id: i64) -> Result<Vec<Member>, Error> {
    let members = sqlx::query_as(
        "select o.name as username, u.display_name, m.role
        from org_members m join users u on u.id = m.user_id join owners o on o.id = u.id
        where m.org_id = $1
        order by m.role = 'owner' desc, o.name",
    )
    .bind(org_id)
    .fetch_all(pool)
    .await?;
    Ok(members)
}

pub async fn for_user(pool: &PgPool, user_id: i64) -> Result<Vec<UserOrg>, Error> {
    let orgs = sqlx::query_as(concat!(
        "select ",
        org_columns!(),
        ", m.role from org_members m
        join orgs g on g.id = m.org_id
        join owners o on o.id = g.id
        where m.user_id = $1
        order by o.name"
    ))
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    Ok(orgs)
}

async fn keep_an_owner(
    conn: &mut PgConnection,
    org_id: i64,
    user_id: i64,
    next: Option<Role>,
) -> Result<(), Error> {
    sqlx::query("select id from orgs where id = $1 for update")
        .bind(org_id)
        .execute(&mut *conn)
        .await?;
    if next == Some(Role::Owner) {
        return Ok(());
    }
    let (current, owners): (Option<String>, i64) = sqlx::query_as(
        "select (select role from org_members where org_id = $1 and user_id = $2),
            (select count(*) from org_members where org_id = $1 and role = 'owner')",
    )
    .bind(org_id)
    .bind(user_id)
    .fetch_one(conn)
    .await?;
    if current.as_deref() == Some("owner") && owners <= 1 {
        return Err(Error::LastOwner);
    }
    Ok(())
}

pub async fn set_member(
    pool: &PgPool,
    org_id: i64,
    user_id: i64,
    role: Role,
) -> Result<Member, Error> {
    let mut tx = pool.begin().await?;
    keep_an_owner(&mut tx, org_id, user_id, Some(role)).await?;
    let member = sqlx::query_as(
        "with m as (
            insert into org_members (org_id, user_id, role) values ($1, $2, $3)
            on conflict (org_id, user_id) do update set role = excluded.role
            returning user_id, role
        )
        select o.name as username, u.display_name, m.role
        from m join users u on u.id = m.user_id join owners o on o.id = u.id",
    )
    .bind(org_id)
    .bind(user_id)
    .bind(role.as_str())
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(member)
}

pub async fn remove_member(pool: &PgPool, org_id: i64, user_id: i64) -> Result<bool, Error> {
    let mut tx = pool.begin().await?;
    keep_an_owner(&mut tx, org_id, user_id, None).await?;
    let done = sqlx::query("delete from org_members where org_id = $1 and user_id = $2")
        .bind(org_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
pub(crate) async fn fixture(pool: &PgPool, name: &str, owner: i64) -> Org {
    create(
        pool,
        NewOrg {
            name,
            display_name: "",
            description: "",
        },
        owner,
    )
    .await
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::users;

    #[sqlx::test]
    async fn create_makes_the_creator_owner_and_shares_the_name_space(pool: PgPool) {
        let alice = users::fixture(&pool, "alice").await;
        let acme = create(
            &pool,
            NewOrg {
                name: "acme",
                display_name: "Acme",
                description: "rockets",
            },
            alice.id,
        )
        .await
        .unwrap();
        assert_eq!(
            (
                acme.name.as_str(),
                acme.display_name.as_str(),
                acme.description.as_str()
            ),
            ("acme", "Acme", "rockets")
        );
        let found = find(&pool, "acme", Some(alice.id)).await.unwrap().unwrap();
        assert_eq!((found.org, found.role), (acme.clone(), Some(Role::Owner)));
        assert_eq!(find(&pool, "acme", None).await.unwrap().unwrap().role, None);
        assert!(find(&pool, "alice", None).await.unwrap().is_none());
        for name in ["acme", "alice"] {
            let err = create(
                &pool,
                NewOrg {
                    name,
                    display_name: "",
                    description: "",
                },
                alice.id,
            )
            .await
            .unwrap_err();
            assert!(matches!(err, Error::NameTaken), "{name}: {err:?}");
        }
        assert_eq!(
            for_user(&pool, alice.id).await.unwrap(),
            [UserOrg {
                org: acme,
                role: Role::Owner
            }]
        );
    }

    #[sqlx::test]
    async fn owner_tells_users_from_orgs(pool: PgPool) {
        let alice = users::fixture(&pool, "alice").await;
        let bob = users::fixture(&pool, "bob").await;
        let acme = fixture(&pool, "acme", alice.id).await;
        let user = owner(&pool, "alice", Some(bob.id)).await.unwrap().unwrap();
        assert_eq!(
            (user.kind, user.id, user.role),
            (OwnerKind::User, alice.id, None)
        );
        let org = owner(&pool, "acme", Some(alice.id)).await.unwrap().unwrap();
        assert_eq!(
            (org.kind, org.id, org.role),
            (OwnerKind::Org, acme.id, Some(Role::Owner))
        );
        assert_eq!(
            owner(&pool, "acme", Some(bob.id))
                .await
                .unwrap()
                .unwrap()
                .role,
            None
        );
        assert!(owner(&pool, "nobody", None).await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn site_admins_act_as_org_owners(pool: PgPool) {
        let alice = users::fixture(&pool, "alice").await;
        let root = users::fixture(&pool, "root").await;
        sqlx::query("update users set is_admin = true where id = $1")
            .bind(root.id)
            .execute(&pool)
            .await
            .unwrap();
        fixture(&pool, "acme", alice.id).await;
        assert_eq!(
            find(&pool, "acme", Some(root.id))
                .await
                .unwrap()
                .unwrap()
                .role,
            Some(Role::Owner)
        );
    }

    #[sqlx::test]
    async fn update_and_members(pool: PgPool) {
        let alice = users::fixture(&pool, "alice").await;
        let bob = users::fixture(&pool, "bob").await;
        let acme = fixture(&pool, "acme", alice.id).await;
        let changed = update(
            &pool,
            acme.id,
            OrgPatch {
                description: Some("new"),
                ..OrgPatch::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (changed.description.as_str(), changed.display_name.as_str()),
            ("new", "")
        );
        set_member(&pool, acme.id, bob.id, Role::Developer)
            .await
            .unwrap();
        let listed: Vec<(String, Role)> = members(&pool, acme.id)
            .await
            .unwrap()
            .into_iter()
            .map(|member| (member.username, member.role))
            .collect();
        assert_eq!(
            listed,
            [
                ("alice".to_owned(), Role::Owner),
                ("bob".to_owned(), Role::Developer)
            ]
        );
        assert!(remove_member(&pool, acme.id, bob.id).await.unwrap());
        assert!(!remove_member(&pool, acme.id, bob.id).await.unwrap());
    }

    #[sqlx::test]
    async fn the_last_owner_stays(pool: PgPool) {
        let alice = users::fixture(&pool, "alice").await;
        let bob = users::fixture(&pool, "bob").await;
        let acme = fixture(&pool, "acme", alice.id).await;
        for err in [
            set_member(&pool, acme.id, alice.id, Role::Maintainer)
                .await
                .unwrap_err(),
            remove_member(&pool, acme.id, alice.id).await.unwrap_err(),
        ] {
            assert!(matches!(err, Error::LastOwner), "{err:?}");
        }
        set_member(&pool, acme.id, bob.id, Role::Owner)
            .await
            .unwrap();
        set_member(&pool, acme.id, alice.id, Role::Developer)
            .await
            .unwrap();
        let err = remove_member(&pool, acme.id, bob.id).await.unwrap_err();
        assert!(matches!(err, Error::LastOwner), "{err:?}");
    }

    #[sqlx::test]
    async fn two_owners_demoting_each_other_leave_one(pool: PgPool) {
        let alice = users::fixture(&pool, "alice").await;
        let bob = users::fixture(&pool, "bob").await;
        let acme = fixture(&pool, "acme", alice.id).await;
        set_member(&pool, acme.id, bob.id, Role::Owner)
            .await
            .unwrap();
        let (first, second) = tokio::join!(
            set_member(&pool, acme.id, alice.id, Role::Reporter),
            set_member(&pool, acme.id, bob.id, Role::Reporter),
        );
        let refused = [&first, &second]
            .iter()
            .filter(|done| matches!(done, Err(Error::LastOwner)))
            .count();
        assert_eq!(refused, 1, "{first:?} {second:?}");
        let (owners,): (i64,) =
            sqlx::query_as("select count(*) from org_members where role = 'owner'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(owners, 1);
    }
}
