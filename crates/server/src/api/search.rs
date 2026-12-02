use axum::extract::State;
use kibotos_core::search::Segment;
use kibotos_core::{Action, IssueState, PullState};
use kibotos_db::repos::Repo;
use kibotos_db::search::{self, Counts, Kind, TextHit};
use kibotos_git::{Match, Sha};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{Json, Page, Query};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};

const MAX_QUERY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum SearchType {
    Repos,
    Issues,
    Pulls,
    Code,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    /// Words to find, 1 to 256 characters; quotes, `or` and `-` work as on the web
    q: Option<String>,
    /// repos (default), issues, pulls or code
    r#type: Option<String>,
    /// owner/name; code search needs one
    repo: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Hit {
    Repo {
        repo: Repo,
    },
    Issue {
        /// owner/name
        repo: String,
        number: i64,
        title: String,
        state: IssueState,
        snippet: Vec<Segment>,
    },
    Pull {
        /// owner/name
        repo: String,
        number: i64,
        title: String,
        state: PullState,
        snippet: Vec<Segment>,
    },
    Code {
        path: String,
        line: u32,
        text: String,
    },
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchResults {
    r#type: SearchType,
    /// Hits per type that you can read
    counts: Counts,
    hits: Vec<Hit>,
    more: bool,
    /// Code search stopped early, at 100 lines or its time limit; narrow the query to see the rest
    truncated: bool,
}

impl From<TextHit<IssueState>> for Hit {
    fn from(hit: TextHit<IssueState>) -> Self {
        Self::Issue {
            repo: hit.repo,
            number: hit.number,
            title: hit.title,
            state: hit.state,
            snippet: hit.snippet,
        }
    }
}

impl From<TextHit<PullState>> for Hit {
    fn from(hit: TextHit<PullState>) -> Self {
        Self::Pull {
            repo: hit.repo,
            number: hit.number,
            title: hit.title,
            state: hit.state,
            snippet: hit.snippet,
        }
    }
}

async fn code(state: &AppState, repo: &Repo, q: &str) -> Result<(Vec<Match>, bool), AppError> {
    let refs = state.repos.refs(&repo.owner, &repo.name).await?;
    let Some(sha) = refs
        .branches
        .iter()
        .find(|branch| branch.name == repo.default_branch)
        .and_then(|branch| Sha::parse(&branch.commit))
    else {
        return Ok((Vec::new(), false));
    };
    let _slot = state
        .history_slots
        .acquire()
        .await
        .map_err(AppError::internal)?;
    Ok(state.repos.grep(&repo.owner, &repo.name, &sha, q).await?)
}

#[utoipa::path(
    get,
    path = "/search",
    operation_id = "search",
    tag = "search",
    security((), ("session" = []), ("token" = [])),
    params(SearchQuery, Page),
    responses(
        (status = 200, description = "Hits you can read, 20 per page (code: up to 100 lines on the default branch); issues and pulls ranked title first, with snippets as segments", body = SearchResults),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repo filter names a repository you cannot read", body = ErrorBody),
        (status = 422, description = "invalid q (1 to 256 characters), type, repo (owner/name; code needs one) or page", body = ErrorBody),
    )
)]
pub async fn search(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Query(query): Query<SearchQuery>,
    Query(page): Query<Page>,
) -> Result<Json<SearchResults>, AppError> {
    if let Some(auth) = &auth {
        auth.require(Action::Read)?;
    }
    let page = page.number()?;
    let q = query.q.as_deref().unwrap_or_default().trim().to_owned();
    if q.is_empty() || q.chars().count() > MAX_QUERY || q.contains('\0') {
        return Err(AppError::invalid(
            "q",
            format!("q must be 1 to {MAX_QUERY} characters"),
        ));
    }
    let kind = match query.r#type.as_deref() {
        None | Some("repos") => SearchType::Repos,
        Some("issues") => SearchType::Issues,
        Some("pulls") => SearchType::Pulls,
        Some("code") => SearchType::Code,
        Some(_) => {
            return Err(AppError::invalid(
                "type",
                "type must be repos, issues, pulls or code",
            ));
        }
    };
    let repo = match query.repo.as_deref() {
        Some(full) => {
            let (owner, name) = full
                .split_once('/')
                .filter(|(owner, name)| !owner.is_empty() && !name.is_empty())
                .ok_or_else(|| AppError::invalid("repo", "repo must be owner/name"))?;
            Some(
                auth::repo(&state, auth.as_ref(), owner, name, Action::Read)
                    .await?
                    .repo,
            )
        }
        None if kind == SearchType::Code => {
            return Err(AppError::invalid("repo", "code search needs a repo"));
        }
        None => None,
    };
    let viewer = auth.as_ref().map(|auth| auth.user.id);
    let repo_id = repo.as_ref().map(|repo| repo.id);
    let counts = search::counts(&state.db, &q, viewer, repo_id).await?;
    let (hits, more, truncated) = match (kind, &repo) {
        (SearchType::Repos, _) => {
            let (found, more) = search::repos(&state.db, &q, viewer, repo_id, page).await?;
            (
                found.into_iter().map(|repo| Hit::Repo { repo }).collect(),
                more,
                false,
            )
        }
        (SearchType::Issues, _) => {
            let (found, more) =
                search::texts::<IssueState>(&state.db, Kind::Issues, &q, viewer, repo_id, page)
                    .await?;
            (found.into_iter().map(Hit::from).collect(), more, false)
        }
        (SearchType::Pulls, _) => {
            let (found, more) =
                search::texts::<PullState>(&state.db, Kind::Pulls, &q, viewer, repo_id, page)
                    .await?;
            (found.into_iter().map(Hit::from).collect(), more, false)
        }
        (SearchType::Code, Some(repo)) if page == 1 => {
            let (found, truncated) = code(&state, repo, &q).await?;
            let hits = found
                .into_iter()
                .map(|found| Hit::Code {
                    path: found.path,
                    line: found.line,
                    text: found.text,
                })
                .collect();
            (hits, false, truncated)
        }
        (SearchType::Code, _) => (Vec::new(), false, false),
    };
    Ok(Json(SearchResults {
        r#type: kind,
        counts,
        hits,
        more,
        truncated,
    }))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::TestApp;

    fn titles(reply: &Value) -> Vec<&str> {
        reply["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["title"].as_str().unwrap())
            .collect()
    }

    #[sqlx::test]
    async fn search_shows_and_counts_only_what_you_can_read(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let carol = app.signup("carol").await;
        app.repo(&alice, "zoo", "public").await;
        app.repo(&alice, "vault", "private").await;
        for (repo, title) in [("zoo", "A zebra escaped"), ("vault", "Hidden zebra")] {
            let reply = app
                .post(&format!("/repos/alice/{repo}/issues"))
                .cookie(&alice)
                .json(json!({ "title": title, "body": "it ran" }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::CREATED);
        }
        let as_carol = app
            .get("/search?q=zebra&type=issues")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(as_carol.status, StatusCode::OK, "{as_carol:?}");
        assert_eq!(as_carol.json["type"], "issues");
        assert_eq!(
            as_carol.json["counts"],
            json!({ "repos": 0, "issues": 1, "pulls": 0 })
        );
        assert_eq!(titles(&as_carol.json), ["A zebra escaped"]);
        let hit = &as_carol.json["hits"][0];
        assert_eq!(
            (&hit["type"], &hit["repo"], &hit["number"]),
            (&json!("issue"), &json!("alice/zoo"), &json!(1))
        );
        assert!(
            hit["snippet"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["hit"] == true)
        );
        assert_eq!(
            app.get("/search?q=zebra&type=issues").send().await.json["counts"]["issues"],
            1
        );

        let as_alice = app
            .get("/search?q=zebra&type=issues")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(as_alice.json["counts"]["issues"], 2);
        let repos = app.get("/search?q=vault").cookie(&alice).send().await;
        assert_eq!(repos.json["type"], "repos");
        assert_eq!(repos.json["hits"][0]["repo"]["name"], "vault");
        assert_eq!(
            app.get("/search?q=vault").cookie(&carol).send().await.json["hits"],
            json!([])
        );
        let narrowed = app
            .get("/search?q=zebra&type=issues&repo=alice/vault")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(titles(&narrowed.json), ["Hidden zebra"]);
        let hidden = app
            .get("/search?q=zebra&type=issues&repo=alice/vault")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
        assert_eq!(
            app.get("/search?q=zebra&type=pulls").send().await.json["hits"],
            json!([])
        );
    }

    #[sqlx::test]
    async fn code_search_greps_the_default_branch_of_one_readable_repo(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let carol = app.signup("carol").await;
        app.repo(&alice, "zoo", "private").await;
        let empty = app
            .get("/search?q=zebra&type=code&repo=alice/zoo")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(
            empty.json["hits"],
            json!([]),
            "an empty repo has nothing to grep"
        );
        app.commit(
            "alice",
            "zoo",
            "main",
            &[("src/animals.txt", b"lion\nZebra crossing\n")],
        );
        let reply = app
            .get("/search?q=zebra&type=code&repo=alice/zoo")
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(
            reply.json["hits"],
            json!([{ "type": "code", "path": "src/animals.txt", "line": 2, "text": "Zebra crossing" }])
        );
        assert_eq!(
            (&reply.json["more"], &reply.json["truncated"]),
            (&json!(false), &json!(false))
        );
        let hidden = app
            .get("/search?q=zebra&type=code&repo=alice/zoo")
            .cookie(&carol)
            .send()
            .await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    async fn code_search_says_when_it_stopped_at_a_hundred_lines(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "zoo", "public").await;
        let names: Vec<String> = (1..=30).map(|n| format!("f{n}.txt")).collect();
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .map(|name| (name.as_str(), &b"zebra\nzebra\nzebra\nzebra\nzebra\n"[..]))
            .collect();
        app.commit("alice", "zoo", "main", &files);
        let reply = app
            .get("/search?q=zebra&type=code&repo=alice/zoo")
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["hits"].as_array().unwrap().len(), 100);
        assert_eq!(reply.json["more"], false, "code search has no second page");
        assert_eq!(reply.json["truncated"], true);
    }

    #[sqlx::test]
    async fn bad_queries_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let long = format!("/search?q={}", "a".repeat(257));
        for (uri, field) in [
            ("/search", "q"),
            ("/search?q=%20%20", "q"),
            (long.as_str(), "q"),
            ("/search?q=x&type=wiki", "type"),
            ("/search?q=x&type=code", "repo"),
            ("/search?q=x&repo=nope", "repo"),
            ("/search?q=x&page=0", "page"),
        ] {
            let reply = app.get(uri).send().await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field),
                "{uri}"
            );
        }
    }
}
