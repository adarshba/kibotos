use std::str::FromStr;

use kibotos_core::search::{HIT_END, HIT_START, Segment, segments};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use utoipa::ToSchema;

use crate::repos::Repo;
use crate::{Error, offset, parse};

pub const PAGE_SIZE: i64 = 20;

macro_rules! readable {
    () => {
        "(r.visibility = 'public' or repo_role(r.id, $2) is not null)"
    };
}

macro_rules! texts {
    ($table:literal) => {
        concat!(
            "with hits as (
                select i.repo_id, i.number, i.title, i.state, i.body, i.updated_at, i.id,
                    ts_rank(i.search, q) as rank, q
                from ",
            $table,
            " i join repos r on r.id = i.repo_id, websearch_to_tsquery('english', $1) q
                where i.search @@ q and ($3::bigint is null or r.id = $3) and ",
            readable!(),
            " order by rank desc, i.updated_at desc, i.id desc
                limit $4 offset $5
            )
            select o.name || '/' || r.name as repo, h.number, h.title, h.state,
                ts_headline('english',
                    translate(
                        case when to_tsvector('english', h.body) @@ h.q then h.body else h.title end,
                        $6 || $7, ''), h.q,
                    'StartSel=' || $6 || ', StopSel=' || $7 || ', MaxFragments=2, MaxWords=30, MinWords=10')
                    as snippet
            from hits h join repos r on r.id = h.repo_id join owners o on o.id = r.owner_id
            order by h.rank desc, h.updated_at desc, h.id desc"
        )
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct Counts {
    pub repos: i64,
    pub issues: i64,
    pub pulls: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextHit<S> {
    pub repo: String,
    pub number: i64,
    pub title: String,
    pub state: S,
    pub snippet: Vec<Segment>,
}

impl<S> FromRow<'_, PgRow> for TextHit<S>
where
    S: FromStr,
    S::Err: std::error::Error + Send + Sync + 'static,
{
    fn from_row(row: &PgRow) -> sqlx::Result<Self> {
        let snippet: String = row.try_get("snippet")?;
        let state: String = row.try_get("state")?;
        Ok(Self {
            repo: row.try_get("repo")?,
            number: row.try_get("number")?,
            title: row.try_get("title")?,
            state: parse("state", &state)?,
            snippet: segments(&snippet),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Issues,
    Pulls,
}

impl Kind {
    fn sql(self) -> &'static str {
        match self {
            Kind::Issues => texts!("issues"),
            Kind::Pulls => texts!("pull_requests"),
        }
    }
}

fn page<T>(mut found: Vec<T>) -> (Vec<T>, bool) {
    let size = usize::try_from(PAGE_SIZE).unwrap_or(usize::MAX);
    let more = found.len() > size;
    found.truncate(size);
    (found, more)
}

pub async fn counts(
    pool: &PgPool,
    q: &str,
    viewer: Option<i64>,
    repo: Option<i64>,
) -> Result<Counts, Error> {
    let (repos, issues, pulls) = sqlx::query_as(concat!(
        "select
            (select count(*) from repos r
                where r.search @@ websearch_to_tsquery('simple', $1)
                and ($3::bigint is null or r.id = $3) and ",
        readable!(),
        "), (select count(*) from issues i join repos r on r.id = i.repo_id
                where i.search @@ websearch_to_tsquery('english', $1)
                and ($3::bigint is null or r.id = $3) and ",
        readable!(),
        "), (select count(*) from pull_requests i join repos r on r.id = i.repo_id
                where i.search @@ websearch_to_tsquery('english', $1)
                and ($3::bigint is null or r.id = $3) and ",
        readable!(),
        ")"
    ))
    .bind(q)
    .bind(viewer)
    .bind(repo)
    .fetch_one(pool)
    .await?;
    Ok(Counts {
        repos,
        issues,
        pulls,
    })
}

pub async fn repos(
    pool: &PgPool,
    q: &str,
    viewer: Option<i64>,
    repo: Option<i64>,
    number: i64,
) -> Result<(Vec<Repo>, bool), Error> {
    let found = sqlx::query_as(concat!(
        "select r.id, o.name as owner, r.name, r.description, r.visibility, r.default_branch,
            r.created_at, r.updated_at, r.pushed_at
        from repos r join owners o on o.id = r.owner_id,
            websearch_to_tsquery('simple', $1) q
        where r.search @@ q and ($3::bigint is null or r.id = $3) and ",
        readable!(),
        " order by ts_rank(r.search, q) desc, r.updated_at desc, r.id desc
        limit $4 offset $5"
    ))
    .bind(q)
    .bind(viewer)
    .bind(repo)
    .bind(PAGE_SIZE + 1)
    .bind(offset(number, PAGE_SIZE))
    .fetch_all(pool)
    .await?;
    Ok(page(found))
}

pub async fn texts<S>(
    pool: &PgPool,
    kind: Kind,
    q: &str,
    viewer: Option<i64>,
    repo: Option<i64>,
    number: i64,
) -> Result<(Vec<TextHit<S>>, bool), Error>
where
    S: FromStr + Send + Unpin,
    S::Err: std::error::Error + Send + Sync + 'static,
{
    let found = sqlx::query_as(kind.sql())
        .bind(q)
        .bind(viewer)
        .bind(repo)
        .bind(PAGE_SIZE + 1)
        .bind(offset(number, PAGE_SIZE))
        .bind(HIT_START.to_string())
        .bind(HIT_END.to_string())
        .fetch_all(pool)
        .await?;
    Ok(page(found))
}

#[cfg(test)]
mod tests {
    use kibotos_core::{IssueState, PullState, Role, Visibility};

    use super::*;
    use crate::repos::{self, NewRepo};
    use crate::users::fixture;

    async fn repo(
        pool: &PgPool,
        owner: i64,
        name: &str,
        description: &str,
        visibility: Visibility,
    ) -> Repo {
        let mut conn = pool.acquire().await.unwrap();
        repos::insert(
            &mut conn,
            NewRepo {
                owner_id: owner,
                name,
                description,
                visibility,
            },
        )
        .await
        .unwrap()
    }

    async fn issue(pool: &PgPool, repo: &Repo, number: i64, title: &str, body: &str) {
        sqlx::query("insert into issues (repo_id, number, title, body) values ($1, $2, $3, $4)")
            .bind(repo.id)
            .bind(number)
            .bind(title)
            .bind(body)
            .execute(pool)
            .await
            .unwrap();
    }

    #[sqlx::test]
    async fn search_never_counts_or_shows_what_the_viewer_cannot_read(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let carol = fixture(&pool, "carol").await;
        let open = repo(&pool, alice.id, "zoo", "animals", Visibility::Public).await;
        let secret = repo(&pool, alice.id, "vault", "zebra plans", Visibility::Private).await;
        issue(&pool, &open, 1, "A zebra escaped", "It ran past the gate").await;
        issue(&pool, &secret, 1, "Secret", "the zebra is hidden here").await;

        let anonymous = counts(&pool, "zebra", None, None).await.unwrap();
        assert_eq!(
            anonymous,
            Counts {
                repos: 0,
                issues: 1,
                pulls: 0
            }
        );
        assert_eq!(
            counts(&pool, "zebra", Some(carol.id), None).await.unwrap(),
            anonymous
        );
        let (hits, more) =
            texts::<IssueState>(&pool, Kind::Issues, "zebra", Some(carol.id), None, 1)
                .await
                .unwrap();
        assert!(!more);
        assert_eq!(
            hits.iter().map(|hit| hit.repo.as_str()).collect::<Vec<_>>(),
            ["alice/zoo"]
        );
        assert_eq!(hits[0].title, "A zebra escaped");
        assert_eq!(hits[0].state, IssueState::Open);
        assert!(
            hits[0]
                .snippet
                .iter()
                .any(|segment| segment.hit && segment.text == "zebra"),
            "{:?}",
            hits[0].snippet
        );

        assert_eq!(
            counts(&pool, "zebra", Some(alice.id), None).await.unwrap(),
            Counts {
                repos: 1,
                issues: 2,
                pulls: 0
            }
        );
        repos::set_collaborator(&pool, secret.id, carol.id, Role::Reporter)
            .await
            .unwrap();
        assert_eq!(
            counts(&pool, "zebra", Some(carol.id), None)
                .await
                .unwrap()
                .issues,
            2
        );
        let (found, _) = repos(&pool, "zebra", Some(carol.id), None, 1)
            .await
            .unwrap();
        assert_eq!(found, std::slice::from_ref(&secret));
        let (narrowed, _) = texts::<IssueState>(
            &pool,
            Kind::Issues,
            "zebra",
            Some(carol.id),
            Some(secret.id),
            1,
        )
        .await
        .unwrap();
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0].repo, "alice/vault");
    }

    #[sqlx::test]
    async fn marker_characters_typed_by_an_author_never_become_hits(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let open = repo(&pool, alice.id, "zoo", "", Visibility::Public).await;
        issue(
            &pool,
            &open,
            1,
            "Sighting",
            "the zebra ran past \u{E000}password\u{E001} quickly \u{E000}and on",
        )
        .await;
        let (hits, _) = texts::<IssueState>(&pool, Kind::Issues, "zebra", None, None, 1)
            .await
            .unwrap();
        let marked: Vec<&str> = hits[0]
            .snippet
            .iter()
            .filter(|segment| segment.hit)
            .map(|segment| segment.text.as_str())
            .collect();
        assert_eq!(marked, ["zebra"], "{:?}", hits[0].snippet);
    }

    #[sqlx::test]
    async fn results_rank_titles_first_and_page_by_twenty(pool: PgPool) {
        let alice = fixture(&pool, "alice").await;
        let open = repo(&pool, alice.id, "zoo", "", Visibility::Public).await;
        issue(&pool, &open, 1, "Feeding", "the lion eats").await;
        issue(&pool, &open, 2, "Lion cage", "").await;
        for number in 3..=PAGE_SIZE + 2 {
            issue(&pool, &open, number, "Otter", "about a lion").await;
        }
        let (first, more) = texts::<IssueState>(&pool, Kind::Issues, "lion", None, None, 1)
            .await
            .unwrap();
        assert!(more);
        assert_eq!(first.len(), 20);
        assert_eq!(first[0].number, 2, "a title hit outranks body hits");
        let (second, more) = texts::<IssueState>(&pool, Kind::Issues, "lion", None, None, 2)
            .await
            .unwrap();
        assert!(!more);
        assert_eq!(second.len(), 2);
        assert_eq!(
            texts::<PullState>(&pool, Kind::Pulls, "lion", None, None, 1)
                .await
                .unwrap()
                .0,
            []
        );
        assert_eq!(
            counts(&pool, "the", None, None).await.unwrap().issues,
            0,
            "stop words match nothing"
        );
    }
}
