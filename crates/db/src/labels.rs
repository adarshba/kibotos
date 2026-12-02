use kibotos_core::MilestoneState;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgConnection, PgPool};
use time::Date;
use utoipa::ToSchema;

use crate::{Edit, Error, unique_violation};

macro_rules! label_columns {
    () => {
        "l.id, l.name, l.color, l.description,
        (select count(*) from issue_labels il
            join issues i on i.repo_id = il.repo_id and i.id = il.issue_id
            where il.repo_id = l.repo_id and il.label_id = l.id and i.state = 'open') as open_issues"
    };
}

macro_rules! milestone_columns {
    () => {
        "m.id, m.title, m.description, m.state, m.due_on,
        (select count(*) from issues i
            where i.repo_id = m.repo_id and i.milestone_id = m.id and i.state = 'open') as open_issues,
        (select count(*) from issues i
            where i.repo_id = m.repo_id and i.milestone_id = m.id and i.state = 'closed') as closed_issues"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, Deserialize, ToSchema)]
pub struct LabelChip {
    pub id: i64,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Label {
    pub id: i64,
    pub name: String,
    pub color: String,
    pub description: String,
    pub open_issues: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct NewLabel<'a> {
    pub name: &'a str,
    pub color: &'a str,
    pub description: &'a str,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LabelPatch<'a> {
    pub name: Option<&'a str>,
    pub color: Option<&'a str>,
    pub description: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, Deserialize, ToSchema)]
pub struct MilestoneRef {
    pub id: i64,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, ToSchema)]
pub struct Milestone {
    pub id: i64,
    pub title: String,
    pub description: String,
    #[sqlx(try_from = "String")]
    pub state: MilestoneState,
    #[schema(required = true)]
    pub due_on: Option<Date>,
    pub open_issues: i64,
    pub closed_issues: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct NewMilestone<'a> {
    pub title: &'a str,
    pub description: &'a str,
    pub due_on: Option<Date>,
    pub state: MilestoneState,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MilestonePatch<'a> {
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub due_on: Edit<Date>,
    pub state: Option<MilestoneState>,
}

fn label_taken(err: sqlx::Error) -> Error {
    unique_violation(err, |constraint| {
        (constraint == "labels_repo_id_name_key").then_some(Error::LabelTaken)
    })
}

fn milestone_taken(err: sqlx::Error) -> Error {
    unique_violation(err, |constraint| {
        (constraint == "milestones_repo_id_title_key").then_some(Error::MilestoneTaken)
    })
}

pub async fn list(pool: &PgPool, repo_id: i64) -> Result<Vec<Label>, Error> {
    let labels = sqlx::query_as(concat!(
        "select ",
        label_columns!(),
        " from labels l where l.repo_id = $1 order by lower(l.name), l.id"
    ))
    .bind(repo_id)
    .fetch_all(pool)
    .await?;
    Ok(labels)
}

pub async fn create(pool: &PgPool, repo_id: i64, label: NewLabel<'_>) -> Result<Label, Error> {
    sqlx::query_as(concat!(
        "with l as (
            insert into labels (repo_id, name, color, description)
            values ($1, $2, $3, $4)
            returning *
        )
        select ",
        label_columns!(),
        " from l"
    ))
    .bind(repo_id)
    .bind(label.name)
    .bind(label.color)
    .bind(label.description)
    .fetch_one(pool)
    .await
    .map_err(label_taken)
}

pub async fn update(
    pool: &PgPool,
    repo_id: i64,
    id: i64,
    patch: LabelPatch<'_>,
) -> Result<Option<Label>, Error> {
    sqlx::query_as(concat!(
        "with l as (
            update labels set
                name = coalesce($3, name),
                color = coalesce($4, color),
                description = coalesce($5, description)
            where repo_id = $1 and id = $2
            returning *
        )
        select ",
        label_columns!(),
        " from l"
    ))
    .bind(repo_id)
    .bind(id)
    .bind(patch.name)
    .bind(patch.color)
    .bind(patch.description)
    .fetch_optional(pool)
    .await
    .map_err(label_taken)
}

pub async fn delete(pool: &PgPool, repo_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from labels where repo_id = $1 and id = $2")
        .bind(repo_id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn chips(
    conn: &mut PgConnection,
    repo_id: i64,
    ids: &[i64],
) -> Result<Vec<LabelChip>, Error> {
    let chips = sqlx::query_as(
        "select id, name, color from labels where repo_id = $1 and id = any($2)
        order by lower(name), id for share",
    )
    .bind(repo_id)
    .bind(ids)
    .fetch_all(conn)
    .await?;
    Ok(chips)
}

pub async fn milestones(
    pool: &PgPool,
    repo_id: i64,
    state: Option<MilestoneState>,
) -> Result<Vec<Milestone>, Error> {
    let milestones = sqlx::query_as(concat!(
        "select ",
        milestone_columns!(),
        " from milestones m where m.repo_id = $1 and ($2::text is null or m.state = $2)
        order by m.due_on nulls last, lower(m.title), m.id"
    ))
    .bind(repo_id)
    .bind(state.map(MilestoneState::as_str))
    .fetch_all(pool)
    .await?;
    Ok(milestones)
}

pub async fn create_milestone(
    pool: &PgPool,
    repo_id: i64,
    milestone: NewMilestone<'_>,
) -> Result<Milestone, Error> {
    sqlx::query_as(concat!(
        "with m as (
            insert into milestones (repo_id, title, description, due_on, state, closed_at)
            values ($1, $2, $3, $4, $5, case when $5 = 'closed' then now() end)
            returning *
        )
        select ",
        milestone_columns!(),
        " from m"
    ))
    .bind(repo_id)
    .bind(milestone.title)
    .bind(milestone.description)
    .bind(milestone.due_on)
    .bind(milestone.state.as_str())
    .fetch_one(pool)
    .await
    .map_err(milestone_taken)
}

pub async fn update_milestone(
    pool: &PgPool,
    repo_id: i64,
    id: i64,
    patch: MilestonePatch<'_>,
) -> Result<Option<Milestone>, Error> {
    sqlx::query_as(concat!(
        "with m as (
            update milestones set
                title = coalesce($3, title),
                description = coalesce($4, description),
                due_on = case when $5 then $6 else due_on end,
                state = coalesce($7, state),
                closed_at = case
                    when coalesce($7, state) = 'open' then null
                    else coalesce(closed_at, now())
                end
            where repo_id = $1 and id = $2
            returning *
        )
        select ",
        milestone_columns!(),
        " from m"
    ))
    .bind(repo_id)
    .bind(id)
    .bind(patch.title)
    .bind(patch.description)
    .bind(patch.due_on != Edit::Keep)
    .bind(match patch.due_on {
        Edit::Set(day) => Some(day),
        Edit::Keep | Edit::Clear => None,
    })
    .bind(patch.state.map(MilestoneState::as_str))
    .fetch_optional(pool)
    .await
    .map_err(milestone_taken)
}

pub async fn delete_milestone(pool: &PgPool, repo_id: i64, id: i64) -> Result<bool, Error> {
    let done = sqlx::query("delete from milestones where repo_id = $1 and id = $2")
        .bind(repo_id)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn milestone_ref(
    conn: &mut PgConnection,
    repo_id: i64,
    id: i64,
) -> Result<Option<MilestoneRef>, Error> {
    let found =
        sqlx::query_as("select id, title from milestones where repo_id = $1 and id = $2 for share")
            .bind(repo_id)
            .bind(id)
            .fetch_optional(conn)
            .await?;
    Ok(found)
}

#[cfg(test)]
mod tests {
    use kibotos_core::Visibility;
    use time::Month;

    use super::*;
    use crate::issues::{self, NewIssue};
    use crate::repos::{self, NewRepo, Repo};
    use crate::users::fixture;

    async fn repo(pool: &PgPool, name: &str) -> Repo {
        let owner = match crate::users::find_by_username(pool, "alice").await.unwrap() {
            Some(alice) => alice,
            None => fixture(pool, "alice").await,
        };
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner.id,
                name,
                description: "",
                visibility: Visibility::Public,
            },
        )
        .await
        .unwrap()
    }

    fn day(month: Month, day: u8) -> Date {
        Date::from_calendar_date(2027, month, day).unwrap()
    }

    fn new(name: &str) -> NewLabel<'_> {
        NewLabel {
            name,
            color: "#00ff00",
            description: "",
        }
    }

    fn milestone(title: &str) -> NewMilestone<'_> {
        NewMilestone {
            title,
            description: "",
            due_on: None,
            state: MilestoneState::Open,
        }
    }

    async fn issue(
        pool: &PgPool,
        repo: &Repo,
        labels: &[i64],
        milestone: Option<i64>,
        closed: bool,
    ) {
        let author = crate::users::find_by_username(pool, "alice")
            .await
            .unwrap()
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let number = issues::create(
            &mut conn,
            NewIssue {
                repo_id: repo.id,
                author_id: author.id,
                title: "x",
                body: "",
                milestone,
                labels,
                assignees: &[],
            },
        )
        .await
        .unwrap();
        if closed {
            sqlx::query(
                "update issues set state = 'closed', closed_at = now() where repo_id = $1 and number = $2",
            )
            .bind(repo.id)
            .bind(number)
            .execute(pool)
            .await
            .unwrap();
        }
    }

    #[sqlx::test]
    async fn labels_list_by_name_with_open_issue_counts(pool: PgPool) {
        let kibotos = repo(&pool, "kibotos").await;
        let other = repo(&pool, "other").await;
        let ui = create(&pool, kibotos.id, new("ui")).await.unwrap();
        let bug = create(
            &pool,
            kibotos.id,
            NewLabel {
                description: "broken",
                ..new("Bug")
            },
        )
        .await
        .unwrap();
        create(&pool, other.id, new("bug")).await.unwrap();
        issue(&pool, &kibotos, &[bug.id], None, false).await;
        issue(&pool, &kibotos, &[bug.id, ui.id], None, true).await;

        let listed = list(&pool, kibotos.id).await.unwrap();
        let summary: Vec<(&str, &str, i64)> = listed
            .iter()
            .map(|label| {
                (
                    label.name.as_str(),
                    label.description.as_str(),
                    label.open_issues,
                )
            })
            .collect();
        assert_eq!(summary, [("Bug", "broken", 1), ("ui", "", 0)]);
    }

    #[sqlx::test]
    async fn label_names_are_unique_per_repo_ignoring_case(pool: PgPool) {
        let kibotos = repo(&pool, "kibotos").await;
        let bug = create(&pool, kibotos.id, new("bug")).await.unwrap();
        let ui = create(&pool, kibotos.id, new("ui")).await.unwrap();
        let err = create(&pool, kibotos.id, new("BUG")).await.unwrap_err();
        assert!(matches!(err, Error::LabelTaken), "{err:?}");
        let err = update(
            &pool,
            kibotos.id,
            ui.id,
            LabelPatch {
                name: Some("Bug"),
                ..LabelPatch::default()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::LabelTaken), "{err:?}");
        let renamed = update(
            &pool,
            kibotos.id,
            bug.id,
            LabelPatch {
                name: Some("Bug"),
                color: Some("#123abc"),
                description: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            (renamed.name.as_str(), renamed.color.as_str()),
            ("Bug", "#123abc")
        );
        let err = create(
            &pool,
            kibotos.id,
            NewLabel {
                color: "#ABCDEF",
                ..new("caps")
            },
        )
        .await
        .unwrap_err();
        let Error::Sqlx(err) = err else {
            panic!("{err:?}")
        };
        assert_eq!(
            err.as_database_error().and_then(|db| db.constraint()),
            Some("labels_color_check")
        );
    }

    #[sqlx::test]
    async fn labels_of_another_repo_are_out_of_reach(pool: PgPool) {
        let kibotos = repo(&pool, "kibotos").await;
        let other = repo(&pool, "other").await;
        let theirs = create(&pool, other.id, new("bug")).await.unwrap();
        let ours = create(&pool, kibotos.id, new("ui")).await.unwrap();
        assert_eq!(
            update(&pool, kibotos.id, theirs.id, LabelPatch::default())
                .await
                .unwrap(),
            None
        );
        assert!(!delete(&pool, kibotos.id, theirs.id).await.unwrap());
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            chips(&mut conn, kibotos.id, &[theirs.id, ours.id])
                .await
                .unwrap(),
            [LabelChip {
                id: ours.id,
                name: "ui".into(),
                color: "#00ff00".into()
            }]
        );
        assert!(delete(&pool, kibotos.id, ours.id).await.unwrap());
        assert_eq!(list(&pool, kibotos.id).await.unwrap(), []);
    }

    #[sqlx::test]
    async fn milestones_sort_by_due_date_then_title_and_filter_by_state(pool: PgPool) {
        let kibotos = repo(&pool, "kibotos").await;
        let later = create_milestone(
            &pool,
            kibotos.id,
            NewMilestone {
                due_on: Some(day(Month::March, 1)),
                ..milestone("b later")
            },
        )
        .await
        .unwrap();
        let sooner = create_milestone(
            &pool,
            kibotos.id,
            NewMilestone {
                due_on: Some(day(Month::January, 1)),
                ..milestone("z sooner")
            },
        )
        .await
        .unwrap();
        create_milestone(&pool, kibotos.id, milestone("a undated"))
            .await
            .unwrap();
        let done = create_milestone(
            &pool,
            kibotos.id,
            NewMilestone {
                state: MilestoneState::Closed,
                ..milestone("done")
            },
        )
        .await
        .unwrap();
        issue(&pool, &kibotos, &[], Some(sooner.id), false).await;
        issue(&pool, &kibotos, &[], Some(sooner.id), true).await;
        issue(&pool, &kibotos, &[], Some(sooner.id), true).await;

        let titles = |milestones: Vec<Milestone>| -> Vec<String> {
            milestones.into_iter().map(|m| m.title).collect()
        };
        assert_eq!(
            titles(milestones(&pool, kibotos.id, None).await.unwrap()),
            ["z sooner", "b later", "a undated", "done"]
        );
        assert_eq!(
            titles(
                milestones(&pool, kibotos.id, Some(MilestoneState::Closed))
                    .await
                    .unwrap()
            ),
            ["done"]
        );
        let open = milestones(&pool, kibotos.id, Some(MilestoneState::Open))
            .await
            .unwrap();
        assert_eq!(open.len(), 3);
        assert_eq!((open[0].open_issues, open[0].closed_issues), (1, 2));
        assert_eq!(open[0].due_on, Some(day(Month::January, 1)));
        assert_eq!(later.state, MilestoneState::Open);
        assert_eq!(done.state, MilestoneState::Closed);
    }

    #[sqlx::test]
    async fn milestone_updates_set_keep_and_clear_fields(pool: PgPool) {
        let kibotos = repo(&pool, "kibotos").await;
        let v1 = create_milestone(
            &pool,
            kibotos.id,
            NewMilestone {
                due_on: Some(day(Month::January, 1)),
                description: "first",
                ..milestone("v1")
            },
        )
        .await
        .unwrap();
        let kept = update_milestone(&pool, kibotos.id, v1.id, MilestonePatch::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(kept, v1);
        let closed = update_milestone(
            &pool,
            kibotos.id,
            v1.id,
            MilestonePatch {
                title: Some("v1.0"),
                due_on: Edit::Clear,
                state: Some(MilestoneState::Closed),
                ..MilestonePatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(closed.title, "v1.0");
        assert_eq!(closed.description, "first");
        assert_eq!(closed.due_on, None);
        assert_eq!(closed.state, MilestoneState::Closed);
        let reopened = update_milestone(
            &pool,
            kibotos.id,
            v1.id,
            MilestonePatch {
                due_on: Edit::Set(day(Month::February, 2)),
                state: Some(MilestoneState::Open),
                ..MilestonePatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(reopened.due_on, Some(day(Month::February, 2)));
        assert_eq!(reopened.state, MilestoneState::Open);

        create_milestone(&pool, kibotos.id, milestone("v2"))
            .await
            .unwrap();
        let err = create_milestone(&pool, kibotos.id, milestone("V1.0"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::MilestoneTaken), "{err:?}");
        let err = update_milestone(
            &pool,
            kibotos.id,
            v1.id,
            MilestonePatch {
                title: Some("V2"),
                ..MilestonePatch::default()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::MilestoneTaken), "{err:?}");
    }

    #[sqlx::test]
    async fn milestones_of_another_repo_are_out_of_reach(pool: PgPool) {
        let kibotos = repo(&pool, "kibotos").await;
        let other = repo(&pool, "other").await;
        let theirs = create_milestone(&pool, other.id, milestone("v1"))
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            milestone_ref(&mut conn, kibotos.id, theirs.id)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            milestone_ref(&mut conn, other.id, theirs.id).await.unwrap(),
            Some(MilestoneRef {
                id: theirs.id,
                title: "v1".into()
            })
        );
        assert_eq!(
            update_milestone(&pool, kibotos.id, theirs.id, MilestonePatch::default())
                .await
                .unwrap(),
            None
        );
        assert!(
            !delete_milestone(&pool, kibotos.id, theirs.id)
                .await
                .unwrap()
        );
        assert!(delete_milestone(&pool, other.id, theirs.id).await.unwrap());
    }
}
