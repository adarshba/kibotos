use kibotos_core::TeamRole;
use serde::Serialize;
use sqlx::{FromRow, PgPool};
use utoipa::ToSchema;

use crate::{Error, unique_violation};

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Team {
    #[serde(skip)]
    pub id: i64,
    pub name: String,
    pub description: String,
    pub members: i64,
    pub repos: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct TeamMember {
    pub username: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct TeamGrant {
    pub name: String,
    #[sqlx(try_from = "String")]
    pub role: TeamRole,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct TeamDetail {
    pub name: String,
    pub description: String,
    pub members: Vec<TeamMember>,
    pub repos: Vec<TeamGrant>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TeamPatch<'a> {
    pub name: Option<&'a str>,
    pub description: Option<&'a str>,
}

macro_rules! team_columns {
    () => {
        "t.id, t.name, t.description,
        (select count(*) from team_members m where m.team_id = t.id) as members,
        (select count(*) from team_repos g where g.team_id = t.id) as repos"
    };
}

fn exists(err: sqlx::Error) -> Error {
    unique_violation(err, |constraint| {
        (constraint == "teams_org_id_name_key").then_some(Error::TeamExists)
    })
}

pub async fn create(
    pool: &PgPool,
    org_id: i64,
    name: &str,
    description: &str,
) -> Result<Team, Error> {
    sqlx::query_as(concat!(
        "with t as (
            insert into teams (org_id, name, description) values ($1, $2, $3) returning *
        )
        select ",
        team_columns!(),
        " from t"
    ))
    .bind(org_id)
    .bind(name)
    .bind(description)
    .fetch_one(pool)
    .await
    .map_err(exists)
}

pub async fn list(pool: &PgPool, org_id: i64, member: Option<i64>) -> Result<Vec<Team>, Error> {
    let teams = sqlx::query_as(concat!(
        "select ",
        team_columns!(),
        " from teams t
        where t.org_id = $1 and ($2::bigint is null
            or exists (select 1 from team_members m where m.team_id = t.id and m.user_id = $2))
        order by t.name"
    ))
    .bind(org_id)
    .bind(member)
    .fetch_all(pool)
    .await?;
    Ok(teams)
}

pub async fn find(pool: &PgPool, org_id: i64, name: &str) -> Result<Option<Team>, Error> {
    let team = sqlx::query_as(concat!(
        "select ",
        team_columns!(),
        " from teams t where t.org_id = $1 and t.name = $2"
    ))
    .bind(org_id)
    .bind(name)
    .fetch_optional(pool)
    .await?;
    Ok(team)
}

pub async fn is_member(pool: &PgPool, team_id: i64, user_id: i64) -> Result<bool, Error> {
    let (member,): (bool,) = sqlx::query_as(
        "select exists (select 1 from team_members where team_id = $1 and user_id = $2)",
    )
    .bind(team_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(member)
}

pub async fn detail(pool: &PgPool, team: &Team) -> Result<TeamDetail, Error> {
    let members = sqlx::query_as(
        "select o.name as username, u.display_name
        from team_members m join users u on u.id = m.user_id join owners o on o.id = u.id
        where m.team_id = $1 order by o.name",
    )
    .bind(team.id)
    .fetch_all(pool)
    .await?;
    let repos = sqlx::query_as(
        "select r.name, g.role from team_repos g join repos r on r.id = g.repo_id
        where g.team_id = $1 order by r.name",
    )
    .bind(team.id)
    .fetch_all(pool)
    .await?;
    Ok(TeamDetail {
        name: team.name.clone(),
        description: team.description.clone(),
        members,
        repos,
    })
}

pub async fn update(pool: &PgPool, id: i64, patch: TeamPatch<'_>) -> Result<Team, Error> {
    sqlx::query_as(concat!(
        "with t as (
            update teams set name = coalesce($2, name), description = coalesce($3, description)
            where id = $1 returning *
        )
        select ",
        team_columns!(),
        " from t"
    ))
    .bind(id)
    .bind(patch.name)
    .bind(patch.description)
    .fetch_one(pool)
    .await
    .map_err(exists)
}

pub async fn delete(pool: &PgPool, id: i64) -> Result<(), Error> {
    sqlx::query("delete from teams where id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_member(pool: &PgPool, team_id: i64, user_id: i64) -> Result<TeamMember, Error> {
    let member = sqlx::query_as(
        "with m as (
            insert into team_members (team_id, user_id) values ($1, $2)
            on conflict do nothing
        )
        select o.name as username, u.display_name
        from users u join owners o on o.id = u.id where u.id = $2",
    )
    .bind(team_id)
    .bind(user_id)
    .fetch_one(pool)
    .await?;
    Ok(member)
}

pub async fn remove_member(pool: &PgPool, team_id: i64, user_id: i64) -> Result<(), Error> {
    sqlx::query("delete from team_members where team_id = $1 and user_id = $2")
        .bind(team_id)
        .bind(user_id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_grant(
    pool: &PgPool,
    team_id: i64,
    org_id: i64,
    repo_id: i64,
    role: TeamRole,
) -> Result<TeamGrant, Error> {
    let grant = sqlx::query_as(
        "with g as (
            insert into team_repos (team_id, org_id, repo_id, role) values ($1, $2, $3, $4)
            on conflict (team_id, repo_id) do update set role = excluded.role
            returning repo_id, role
        )
        select r.name, g.role from g join repos r on r.id = g.repo_id",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(repo_id)
    .bind(role.as_str())
    .fetch_one(pool)
    .await?;
    Ok(grant)
}

pub async fn remove_grant(pool: &PgPool, team_id: i64, repo_id: i64) -> Result<(), Error> {
    sqlx::query("delete from team_repos where team_id = $1 and repo_id = $2")
        .bind(team_id)
        .bind(repo_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use kibotos_core::{Role, Visibility};

    use super::*;
    use crate::orgs;
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::{User, fixture};

    async fn repo(pool: &PgPool, owner_id: i64, name: &str) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id,
                name,
                description: "",
                visibility: Visibility::Private,
            },
        )
        .await
        .unwrap()
    }

    async fn role(pool: &PgPool, repo: &Repo, user: &User) -> Option<Role> {
        repos::find(pool, &repo.owner, &repo.name, Some(user.id))
            .await
            .unwrap()
            .unwrap()
            .role
    }

    #[sqlx::test]
    async fn teams_list_count_and_detail(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let acme = orgs::fixture(&pool, "acme", alice.id).await;
        let app = repo(&pool, acme.id, "app").await;
        let devs = create(&pool, acme.id, "devs", "the devs").await.unwrap();
        let ops = create(&pool, acme.id, "ops", "").await.unwrap();
        let err = create(&pool, acme.id, "devs", "").await.unwrap_err();
        assert!(matches!(err, Error::TeamExists), "{err:?}");
        let added = set_member(&pool, devs.id, bob.id).await.unwrap();
        assert_eq!(added.username, "bob");
        set_member(&pool, devs.id, bob.id).await.unwrap();
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Developer)
            .await
            .unwrap();

        let all = list(&pool, acme.id, None).await.unwrap();
        assert_eq!(
            all.iter()
                .map(|team| (team.name.as_str(), team.members, team.repos))
                .collect::<Vec<_>>(),
            [("devs", 1, 1), ("ops", 0, 0)]
        );
        let bobs = list(&pool, acme.id, Some(bob.id)).await.unwrap();
        assert_eq!(bobs.len(), 1);
        assert!(is_member(&pool, devs.id, bob.id).await.unwrap());
        assert!(!is_member(&pool, ops.id, bob.id).await.unwrap());
        let found = find(&pool, acme.id, "devs").await.unwrap().unwrap();
        assert_eq!(
            detail(&pool, &found).await.unwrap(),
            TeamDetail {
                name: "devs".into(),
                description: "the devs".into(),
                members: vec![TeamMember {
                    username: "bob".into(),
                    display_name: String::new()
                }],
                repos: vec![TeamGrant {
                    name: "app".into(),
                    role: TeamRole::Developer
                }],
            }
        );
        let err = update(
            &pool,
            ops.id,
            TeamPatch {
                name: Some("devs"),
                ..TeamPatch::default()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::TeamExists), "{err:?}");
        let renamed = update(
            &pool,
            ops.id,
            TeamPatch {
                name: Some("sre"),
                description: Some("x"),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (renamed.name.as_str(), renamed.description.as_str()),
            ("sre", "x")
        );
        delete(&pool, ops.id).await.unwrap();
        assert!(find(&pool, acme.id, "sre").await.unwrap().is_none());
    }

    #[sqlx::test]
    async fn grants_give_a_role_and_removing_them_takes_it_back(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let carol = fixture(&pool, "carol").await;
        let acme = orgs::fixture(&pool, "acme", alice.id).await;
        let app = repo(&pool, acme.id, "app").await;
        let devs = create(&pool, acme.id, "devs", "").await.unwrap();
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Developer)
            .await
            .unwrap();
        assert_eq!(role(&pool, &app, &carol).await, None, "not in the team yet");
        set_member(&pool, devs.id, carol.id).await.unwrap();
        assert_eq!(role(&pool, &app, &carol).await, Some(Role::Developer));
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Maintainer)
            .await
            .unwrap();
        assert_eq!(role(&pool, &app, &carol).await, Some(Role::Maintainer));
        remove_grant(&pool, devs.id, app.id).await.unwrap();
        assert_eq!(role(&pool, &app, &carol).await, None);
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Reporter)
            .await
            .unwrap();
        remove_member(&pool, devs.id, carol.id).await.unwrap();
        assert_eq!(role(&pool, &app, &carol).await, None);
    }

    #[sqlx::test]
    async fn a_grant_cannot_point_outside_its_org(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let acme = orgs::fixture(&pool, "acme", alice.id).await;
        let other = orgs::fixture(&pool, "other", alice.id).await;
        let theirs = repo(&pool, other.id, "theirs").await;
        let personal = repo(&pool, alice.id, "personal").await;
        let devs = create(&pool, acme.id, "devs", "").await.unwrap();
        for target in [&theirs, &personal] {
            let err = set_grant(&pool, devs.id, acme.id, target.id, TeamRole::Reporter)
                .await
                .unwrap_err();
            let constraint = match &err {
                Error::Sqlx(err) => err
                    .as_database_error()
                    .and_then(|db| db.constraint())
                    .map(str::to_owned),
                _ => None,
            };
            assert_eq!(
                constraint.as_deref(),
                Some("team_repos_repo_id_org_id_fkey"),
                "{}",
                target.name
            );
        }
        let err = set_grant(&pool, devs.id, other.id, theirs.id, TeamRole::Reporter)
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Sqlx(_)),
            "the team is in acme: {err:?}"
        );
    }

    #[sqlx::test]
    async fn role_is_the_highest_of_every_source(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let root = fixture(&pool, "root").await;
        sqlx::query("update users set is_admin = true where id = $1")
            .bind(root.id)
            .execute(&pool)
            .await
            .unwrap();
        let acme = orgs::fixture(&pool, "acme", alice.id).await;
        let app = repo(&pool, acme.id, "app").await;
        let own = repo(&pool, bob.id, "own").await;
        let devs = create(&pool, acme.id, "devs", "").await.unwrap();
        set_member(&pool, devs.id, bob.id).await.unwrap();

        assert_eq!(role(&pool, &app, &bob).await, None);
        orgs::set_member(&pool, acme.id, bob.id, Role::Reporter)
            .await
            .unwrap();
        assert_eq!(role(&pool, &app, &bob).await, Some(Role::Reporter));
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Developer)
            .await
            .unwrap();
        assert_eq!(role(&pool, &app, &bob).await, Some(Role::Developer));
        repos::set_collaborator(&pool, app.id, bob.id, Role::Maintainer)
            .await
            .unwrap();
        assert_eq!(role(&pool, &app, &bob).await, Some(Role::Maintainer));
        orgs::set_member(&pool, acme.id, bob.id, Role::Owner)
            .await
            .unwrap();
        assert_eq!(role(&pool, &app, &bob).await, Some(Role::Owner));
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Reporter)
            .await
            .unwrap();
        assert_eq!(
            role(&pool, &app, &bob).await,
            Some(Role::Owner),
            "the max wins"
        );
        assert_eq!(role(&pool, &own, &bob).await, Some(Role::Owner), "owner");
        assert_eq!(role(&pool, &app, &root).await, Some(Role::Owner), "admin");
        assert_eq!(
            role(&pool, &own, &alice).await,
            None,
            "org owner, not bob's"
        );
        assert_eq!(
            repos::find(&pool, "acme", "app", None)
                .await
                .unwrap()
                .unwrap()
                .role,
            None
        );
    }

    #[sqlx::test]
    async fn every_listing_follows_team_and_org_grants(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let bob = fixture(&pool, "bob").await;
        let carol = fixture(&pool, "carol").await;
        let acme = orgs::fixture(&pool, "acme", alice.id).await;
        let app = repo(&pool, acme.id, "app").await;
        let devs = create(&pool, acme.id, "devs", "").await.unwrap();
        set_member(&pool, devs.id, carol.id).await.unwrap();
        orgs::set_member(&pool, acme.id, bob.id, Role::Reporter)
            .await
            .unwrap();
        let names = |repos: Vec<Repo>| repos.into_iter().map(|repo| repo.name).collect::<Vec<_>>();
        assert_eq!(
            names(repos::list_for_user(&pool, carol.id, 1).await.unwrap()),
            Vec::<String>::new()
        );
        assert_eq!(
            names(repos::list_for_user(&pool, bob.id, 1).await.unwrap()),
            ["app"]
        );
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Developer)
            .await
            .unwrap();
        assert_eq!(
            names(repos::list_for_user(&pool, carol.id, 1).await.unwrap()),
            ["app"]
        );
        assert_eq!(
            names(
                repos::list_visible(&pool, Some(carol.id), None, 1)
                    .await
                    .unwrap()
            ),
            ["app"]
        );
        let members: Vec<(String, Role)> = repos::members(&pool, app.id)
            .await
            .unwrap()
            .into_iter()
            .map(|member| (member.username, member.role))
            .collect();
        assert_eq!(
            members,
            [
                ("alice".to_owned(), Role::Owner),
                ("bob".to_owned(), Role::Reporter),
                ("carol".to_owned(), Role::Developer),
            ]
        );
        let mut conn = pool.acquire().await.unwrap();
        let readers = repos::readers(&mut conn, app.id, &["carol".into(), "nobody".into()])
            .await
            .unwrap();
        assert_eq!(readers.len(), 1);
        remove_grant(&pool, devs.id, app.id).await.unwrap();
        let readers = repos::readers(&mut conn, app.id, &["carol".into()])
            .await
            .unwrap();
        assert_eq!(readers, []);
        assert_eq!(
            names(
                repos::list_visible(&pool, Some(carol.id), None, 1)
                    .await
                    .unwrap()
            ),
            Vec::<String>::new()
        );
    }

    #[sqlx::test]
    async fn transfer_drops_team_grants_and_keeps_collaborators(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let carol = fixture(&pool, "carol").await;
        let dave = fixture(&pool, "dave").await;
        let acme = orgs::fixture(&pool, "acme", alice.id).await;
        let app = repo(&pool, acme.id, "app").await;
        repo(&pool, alice.id, "taken").await;
        let devs = create(&pool, acme.id, "devs", "").await.unwrap();
        set_member(&pool, devs.id, carol.id).await.unwrap();
        set_grant(&pool, devs.id, acme.id, app.id, TeamRole::Developer)
            .await
            .unwrap();
        repos::set_collaborator(&pool, app.id, dave.id, Role::Reporter)
            .await
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let moved = repos::transfer(&mut tx, app.id, alice.id)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            (moved.owner.as_str(), moved.name.as_str()),
            ("alice", "app")
        );
        assert_eq!(role(&pool, &moved, &carol).await, None);
        assert_eq!(role(&pool, &moved, &dave).await, Some(Role::Reporter));
        assert_eq!(role(&pool, &moved, &alice).await, Some(Role::Owner));
        assert_eq!(
            detail(&pool, &find(&pool, acme.id, "devs").await.unwrap().unwrap())
                .await
                .unwrap()
                .repos,
            []
        );

        let taken = repo(&pool, acme.id, "taken").await;
        let mut tx = pool.begin().await.unwrap();
        let err = repos::transfer(&mut tx, taken.id, alice.id)
            .await
            .unwrap_err();
        assert!(matches!(err, Error::RepoExists), "{err:?}");
    }
}
