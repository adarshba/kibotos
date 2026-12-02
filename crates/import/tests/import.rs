use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kibotos_core::import::{ImportStatus, ImportVia, ItemKind, ItemStatus};
use kibotos_db::imports::{self, ImportItem, ItemTarget, NewJob};
use kibotos_db::users::{self, NewUser, User};
use kibotos_git::{Limits, Store};
use kibotos_import::bitbucket::{Error, Project, PullRequest};
use kibotos_import::mock::{Fault, Mock};
use kibotos_import::{Client, Engine, Refusal, Request, Secret, preflight};
use reqwest::Url;
use serde_json::{Value, json};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

type PullRow = (
    i64,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
);
type CommentRow = (
    i64,
    bool,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    Option<i32>,
);

const TOKEN: &str = "bbt-s3cret-0123456789";
const API: &str = "/rest/api/1.0";
const APP: &str = "/rest/api/1.0/projects/PRJ/repos/app";

fn client(mock: &Mock, token: &str) -> Client {
    Client::new(
        Url::parse(mock.url()).unwrap(),
        Secret::parse(token).unwrap(),
    )
    .unwrap()
    .backoff(Duration::from_millis(5))
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

struct Setup {
    mock: Mock,
    engine: Engine,
    alice: User,
    bob: User,
    _dir: TempDir,
}

async fn user(pool: &PgPool, name: &str) -> User {
    users::create(
        pool,
        NewUser {
            username: name,
            email: &format!("{name}@example.com"),
            display_name: name,
            password_hash: "x",
            is_admin: false,
        },
    )
    .await
    .unwrap()
}

async fn setup_with(pool: &PgPool, mock: Mock, limits: Limits) -> Setup {
    kibotos_db::migrate(pool).await.unwrap();
    let alice = user(pool, "alice").await;
    let bob = user(pool, "bob").await;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    Setup {
        mock,
        engine: Engine {
            db: pool.clone(),
            store,
            slots: Arc::new(Semaphore::new(2)),
            limits,
        },
        alice,
        bob,
        _dir: dir,
    }
}

async fn setup(pool: &PgPool) -> Setup {
    setup_with(pool, Mock::start(TOKEN).await.unwrap(), Limits::default()).await
}

impl Setup {
    async fn run_with(&self, repo: Option<&str>, stop: CancellationToken) -> (i64, ImportStatus) {
        let request = Request::parse(self.mock.url(), "PRJ", repo).unwrap();
        let job = imports::create(
            &self.engine.db,
            NewJob {
                base_url: &request.base_url(),
                project: &request.project,
                repo: request.repo.as_deref(),
                via: ImportVia::Cli,
                created_by: Some(self.alice.id),
            },
        )
        .await
        .unwrap();
        let status = self
            .engine
            .run(
                client(&self.mock, TOKEN),
                job.id,
                Some(self.alice.id),
                request,
                stop,
            )
            .await;
        (job.id, status)
    }

    async fn run(&self) -> (i64, ImportStatus) {
        self.run_with(None, CancellationToken::new()).await
    }

    fn git(&self, name: &str) -> git2::Repository {
        git2::Repository::open_bare(self.engine.store.path("prj", name).unwrap()).unwrap()
    }
}

async fn items(pool: &PgPool, job: i64) -> Vec<ImportItem> {
    let mut all = Vec::new();
    for page in 1.. {
        let (found, more) = imports::items(pool, job, None, page).await.unwrap();
        all.extend(found);
        if !more {
            return all;
        }
    }
    all
}

fn item<'a>(items: &'a [ImportItem], kind: ItemKind, key: &str) -> &'a ImportItem {
    items
        .iter()
        .find(|item| item.kind == kind && item.key == key)
        .unwrap_or_else(|| panic!("no {kind:?} {key} in {items:#?}"))
}

fn reason(items: &[ImportItem], kind: ItemKind, key: &str) -> String {
    item(items, kind, key).reason.clone().unwrap_or_default()
}

async fn text(pool: &PgPool, sql: &'static str) -> Vec<String> {
    sqlx::query_scalar(sql).fetch_all(pool).await.unwrap()
}

async fn dump(pool: &PgPool) -> Vec<String> {
    let tables: Vec<String> = sqlx::query_scalar(
        "select table_name::text from information_schema.tables
        where table_schema = 'public' and table_type = 'BASE TABLE' order by 1",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let mut rows = Vec::new();
    for table in tables {
        let found: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "select row_to_json(t)::text from {table} t order by 1"
        )))
        .fetch_all(pool)
        .await
        .unwrap();
        rows.extend(found.into_iter().map(|row| format!("{table}: {row}")));
    }
    rows
}

#[tokio::test]
async fn the_client_follows_every_page() {
    let mock = Mock::start(TOKEN).await.unwrap();
    mock.page_size(2);
    let client = client(&mock, TOKEN);
    let pulls: Vec<PullRequest> = client
        .all(&format!("{APP}/pull-requests"), &[])
        .await
        .unwrap();
    assert_eq!(
        pulls.iter().map(|pull| pull.id).collect::<Vec<_>>(),
        [3, 2, 1]
    );
    let activities: Vec<Value> = client
        .all(&format!("{APP}/pull-requests/1/activities"), &[])
        .await
        .unwrap();
    assert_eq!(activities.len(), 6, "three pages of two");
}

#[tokio::test]
async fn a_page_that_does_not_move_forward_is_refused() {
    let mock = Mock::start(TOKEN).await.unwrap();
    let path = format!("{API}/projects/PRJ/repos");
    mock.edit(&path, |value| {
        *value = json!({ "values": [], "isLastPage": false, "nextPageStart": 0, "start": 0 });
    });
    let err = client(&mock, TOKEN)
        .all::<Value>(&path, &[])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::PageLoop(_)), "{err:?}");
}

#[tokio::test]
async fn throttled_and_failing_calls_are_retried_within_bounds() {
    let mock = Mock::start(TOKEN).await.unwrap();
    let client = client(&mock, TOKEN);
    let path = format!("{API}/projects/PRJ");

    mock.fail(&path, &[Fault::Throttle(Some(1))]);
    let started = Instant::now();
    let project: Project = client.get(&path, &[]).await.unwrap();
    assert_eq!(project.key, "PRJ");
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "Retry-After is honoured"
    );

    mock.fail(&path, &[Fault::Throttle(None); 5]);
    let project: Project = client.get(&path, &[]).await.unwrap();
    assert_eq!(project.key, "PRJ", "five 429s then success");

    mock.fail(&path, &[Fault::Throttle(None); 6]);
    let err = client.get::<Project>(&path, &[]).await.unwrap_err();
    assert!(matches!(err, Error::RateLimited(_)), "{err:?}");

    mock.fail(&path, &[Fault::Status(502), Fault::Status(503)]);
    let project: Project = client.get(&path, &[]).await.unwrap();
    assert_eq!(project.key, "PRJ", "two 5xx then success");

    mock.fail(&path, &[Fault::Status(500); 3]);
    let err = client.get::<Project>(&path, &[]).await.unwrap_err();
    assert!(matches!(err, Error::Status(500, _)), "{err:?}");

    mock.fail(&path, &[Fault::Status(403)]);
    let err = client.get::<Project>(&path, &[]).await.unwrap_err();
    assert!(matches!(err, Error::Forbidden(_)), "{err:?}");

    let err = self::client(&mock, "wrong")
        .get::<Project>(&path, &[])
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Unauthorized), "{err:?}");
    assert_eq!(err.to_string(), "Bitbucket rejected the token (401)");
}

#[tokio::test]
async fn preflight_names_the_field_at_fault() {
    let mock = Mock::start(TOKEN).await.unwrap();
    let request =
        |project: &str, repo: Option<&str>| Request::parse(mock.url(), project, repo).unwrap();
    let properties = preflight(&client(&mock, TOKEN), &request("PRJ", Some("app")))
        .await
        .unwrap();
    assert_eq!(properties.version, "8.19.1");
    let refused = preflight(&client(&mock, "nope"), &request("PRJ", None))
        .await
        .unwrap_err();
    assert!(matches!(refused, Refusal::Token));
    assert_eq!(refused.field(), Some("token"));
    let refused = preflight(&client(&mock, TOKEN), &request("NOPE", None))
        .await
        .unwrap_err();
    assert_eq!(
        (refused.field(), refused.to_string()),
        (
            Some("project"),
            "no project NOPE on this Bitbucket".to_owned()
        )
    );
    mock.fail(&format!("{API}/projects/PRJ"), &[Fault::Status(403)]);
    let refused = preflight(&client(&mock, TOKEN), &request("PRJ", None))
        .await
        .unwrap_err();
    assert!(matches!(refused, Refusal::ProjectForbidden(_)));
    let refused = preflight(&client(&mock, TOKEN), &request("PRJ", Some("ghost")))
        .await
        .unwrap_err();
    assert_eq!(refused.field(), Some("repo"));
    mock.edit(&format!("{API}/application-properties"), |value| {
        value["version"] = json!("6.10.0");
    });
    let refused = preflight(&client(&mock, TOKEN), &request("PRJ", None))
        .await
        .unwrap_err();
    assert_eq!(refused.field(), Some("url"));
    let gone = Request::parse("http://127.0.0.1:9", "PRJ", None).unwrap();
    let refused = preflight(
        &Client::new(gone.base.clone(), Secret::parse(TOKEN).unwrap())
            .unwrap()
            .backoff(Duration::from_millis(1)),
        &gone,
    )
    .await
    .unwrap_err();
    assert!(matches!(refused, Refusal::Unreachable(_)), "{refused:?}");
    assert_eq!(refused.field(), None);
}

#[tokio::test]
async fn mirror_brings_branches_and_tags_but_no_pull_request_refs() {
    let mock = Mock::start(TOKEN).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.init_bare("prj", "app", 1).await.unwrap();
    let url = format!("{}/scm/prj/app.git", mock.url());
    store
        .mirror("prj", "app", &url, TOKEN, &Limits::default())
        .await
        .unwrap();
    let repo = git2::Repository::open_bare(store.path("prj", "app").unwrap()).unwrap();
    let mut names: Vec<String> = repo
        .references()
        .unwrap()
        .map(|reference| reference.unwrap().name().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "refs/heads/feature/login",
            "refs/heads/main",
            "refs/heads/release/1.x",
            "refs/import/pull/1",
            "refs/import/pull/2",
            "refs/import/pull/3",
            "refs/tags/v1.0",
            "refs/tags/v1.1",
        ]
    );
    let main = repo.find_reference("refs/heads/main").unwrap();
    assert_eq!(main.target().unwrap().to_string(), mock.sha("app:main2"));
    let held = store.refs("prj", "app").await.unwrap();
    store
        .mirror("prj", "app", &url, TOKEN, &Limits::default())
        .await
        .unwrap();
    assert_eq!(
        store.refs("prj", "app").await.unwrap(),
        held,
        "a second fetch changes nothing"
    );
    let wrong = store
        .mirror("prj", "app", &url, "wrong", &Limits::default())
        .await
        .unwrap_err();
    assert!(matches!(wrong, kibotos_git::Error::Fetch(_)), "{wrong:?}");
    assert!(!wrong.to_string().contains(TOKEN));
}

#[tokio::test]
async fn mirror_stops_at_its_size_and_time_limits() {
    let mock = Mock::start(TOKEN).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.init_bare("prj", "app", 1).await.unwrap();
    let url = format!("{}/scm/prj/app.git", mock.url());
    let tiny = Limits {
        git_timeout: Duration::from_secs(60),
        max_repo_bytes: 1,
    };
    mock.slow_git(Duration::from_secs(3));
    let err = store
        .mirror("prj", "app", &url, TOKEN, &tiny)
        .await
        .unwrap_err();
    assert!(matches!(err, kibotos_git::Error::TooLarge(1)), "{err:?}");
    let quick = Limits {
        git_timeout: Duration::from_secs(1),
        max_repo_bytes: u64::MAX,
    };
    let started = Instant::now();
    let err = store
        .mirror("prj", "app", &url, TOKEN, &quick)
        .await
        .unwrap_err();
    assert!(matches!(err, kibotos_git::Error::TimedOut(_)), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[sqlx::test]
async fn a_project_lands_with_authors_numbers_dates_and_threads(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.mock.page_size(2);
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer({
            let captured = captured.clone();
            move || captured.clone()
        })
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .finish();
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let (job, status) = setup.run().await;
    assert_eq!(status, ImportStatus::Succeeded);
    let found = items(&pool, job).await;
    let failed: Vec<&ImportItem> = found
        .iter()
        .filter(|item| matches!(item.status, ItemStatus::Failed | ItemStatus::Pending))
        .collect();
    assert_eq!(failed.len(), 0, "{failed:#?}");
    assert_eq!(
        item(&found, ItemKind::Project, "PRJ").target,
        Some(ItemTarget::Org {
            org: "prj".to_owned()
        })
    );
    assert_eq!(
        item(&found, ItemKind::Repo, "PRJ/app").target,
        Some(ItemTarget::Repo {
            owner: "prj".to_owned(),
            repo: "app".to_owned()
        })
    );
    assert_eq!(
        item(&found, ItemKind::BranchPermissions, "PRJ/app").target,
        Some(ItemTarget::Settings {
            owner: "prj".to_owned(),
            repo: "app".to_owned()
        })
    );
    assert!(
        reason(&found, ItemKind::Permissions, "PRJ").contains("group developers (PROJECT_WRITE)")
    );
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#1").target,
        Some(ItemTarget::Pull {
            owner: "prj".to_owned(),
            repo: "app".to_owned(),
            number: 1
        })
    );
    assert!(
        reason(&found, ItemKind::Pull, "PRJ/app#3").contains("from a fork imported as declined")
    );
    let rules = reason(&found, ItemKind::BranchPermissions, "PRJ/app");
    assert!(
        rules.contains("model_branch matchers are not imported"),
        "{rules}"
    );
    assert!(rules.contains("1 group dropped"), "{rules}");
    assert!(
        reason(&found, ItemKind::MergeChecks, "PRJ/app").contains("required successful builds")
    );
    let job_row = imports::find(&pool, job).await.unwrap().unwrap();
    assert_eq!(job_row.progress.done, job_row.progress.total);

    let org: (String, String) =
        sqlx::query_as("select o.name, g.display_name from orgs g join owners o on o.id = g.id")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(org, ("prj".to_owned(), "Platform".to_owned()));
    let roles: Vec<(String, String)> = sqlx::query_as(
        "select o.name, m.role from org_members m join owners o on o.id = m.user_id order by 1",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(roles, [("alice".to_owned(), "owner".to_owned())]);
    let collaborators = text(&pool, "select role from collaborators").await;
    assert_eq!(collaborators, ["developer"]);
    let repos: Vec<(String, String, String, i32, bool)> = sqlx::query_as(
        "select name, visibility, default_branch, required_approvals, require_resolved_tasks
        from repos order by name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        repos,
        [
            ("app".into(), "private".into(), "main".into(), 1, true),
            ("lib".into(), "public".into(), "main".into(), 0, false)
        ]
    );

    let pulls: Vec<PullRow> = sqlx::query_as(
        "select p.number, p.state, o.name, p.external_author, p.source_branch,
                to_char(p.created_at at time zone 'utc', 'YYYY-MM-DD\"T\"HH24:MI:SS'),
                p.merge_strategy, mb.name
            from pull_requests p left join owners o on o.id = p.author_id
            left join owners mb on mb.id = p.merged_by
            order by p.number",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        pulls,
        [
            (
                1,
                "open".into(),
                Some("alice".into()),
                None,
                "feature/login".into(),
                "2023-11-14T22:15:00".into(),
                None,
                None
            ),
            (
                2,
                "merged".into(),
                Some("alice".into()),
                None,
                "bugfix/crash".into(),
                "2023-11-14T22:30:00".into(),
                Some("merge".into()),
                Some("bob".into())
            ),
            (
                3,
                "declined".into(),
                None,
                Some("Jane Citizen".into()),
                "~JANE/app-fork:topic".into(),
                "2023-11-14T22:46:40".into(),
                None,
                None
            ),
        ]
    );
    let merge_sha = text(
        &pool,
        "select merge_sha from pull_requests where number = 2",
    )
    .await;
    assert_eq!(merge_sha, [setup.mock.sha("app:merge")]);

    let comments: Vec<CommentRow> = sqlx::query_as(
        "select p.number, c.parent_id is null, o.name, c.external_author, c.body, c.side, c.line
            from pr_comments c join pull_requests p on p.id = c.pr_id
            left join owners o on o.id = c.author_id
            order by p.number, c.created_at, c.id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        comments,
        [
            (
                1,
                true,
                None,
                Some("Jane Citizen".into()),
                "Why this change?".into(),
                None,
                None
            ),
            (
                1,
                false,
                Some("alice".into()),
                None,
                "Because the old page broke.".into(),
                None,
                None
            ),
            (
                1,
                false,
                None,
                Some("Jane Citizen".into()),
                "Makes sense.".into(),
                None,
                None
            ),
            (
                1,
                true,
                Some("bob".into()),
                None,
                "Keep this line?".into(),
                Some("old".into()),
                Some(2)
            ),
            (
                1,
                true,
                Some("alice".into()),
                None,
                "Update the docs".into(),
                None,
                None
            ),
            (
                2,
                true,
                None,
                Some("a deleted user".into()),
                "LGTM from a former teammate".into(),
                None,
                None
            ),
            (
                3,
                true,
                Some("alice".into()),
                None,
                "`fork.txt`\n\nPlease split this file".into(),
                None,
                None
            ),
        ]
    );
    let anchor = text(
        &pool,
        "select commit_sha from pr_comments where line is not null",
    )
    .await;
    assert_eq!(anchor, [setup.mock.sha("app:root")]);
    let tasks: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "select t.body, t.state, o.name from pr_tasks t left join owners o on o.id = t.author_id
        order by t.created_at",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        tasks,
        [
            (
                "Add a test for the redirect".into(),
                "open".into(),
                Some("bob".into())
            ),
            (
                "Update the docs".into(),
                "resolved".into(),
                Some("alice".into())
            ),
        ]
    );
    let reviews: Vec<(i64, String, String)> = sqlx::query_as(
        "select p.number, o.name, r.state from pr_reviews r
        join pull_requests p on p.id = r.pr_id join owners o on o.id = r.reviewer_id
        order by 1, 2",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        reviews,
        [
            (1, "bob".into(), "approved".into()),
            (2, "bob".into(), "approved".into()),
            (3, "bob".into(), "approved".into()),
        ]
    );
    let events = text(
        &pool,
        "select p.number || ':' || e.kind from pr_events e join pull_requests p on p.id = e.pr_id
        order by p.number, e.created_at",
    )
    .await;
    assert_eq!(events, ["1:approved", "2:approved", "2:merged"]);
    let snapshot = text(
        &pool,
        "select mergeability from pull_requests where number = 2 and base_sha is not null",
    )
    .await;
    assert_eq!(snapshot, ["clean"], "a merged PR keeps a diff");

    let app = setup.git("app");
    let mut names: Vec<String> = app
        .references()
        .unwrap()
        .map(|reference| reference.unwrap().name().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "refs/heads/feature/login",
            "refs/heads/main",
            "refs/heads/release/1.x",
            "refs/pull/1/head",
            "refs/pull/2/head",
            "refs/pull/3/head",
            "refs/tags/v1.0",
            "refs/tags/v1.1",
        ]
    );
    let pinned = app.find_reference("refs/pull/2/head").unwrap();
    assert_eq!(
        pinned.target().unwrap().to_string(),
        setup.mock.sha("app:fix")
    );
    assert_eq!(app.head().unwrap().name().ok(), Some("refs/heads/main"));

    let leaked: Vec<String> = dump(&pool)
        .await
        .into_iter()
        .filter(|row| row.contains(TOKEN))
        .collect();
    assert_eq!(leaked, Vec::<String>::new());
    let logs = captured.text();
    assert!(logs.contains("import ended"), "{logs}");
    assert!(!logs.contains(TOKEN), "{logs}");
}

#[sqlx::test]
async fn a_second_run_writes_nothing(pool: PgPool) {
    let setup = setup(&pool).await;
    assert_eq!(setup.run().await.1, ImportStatus::Succeeded);
    let snapshot = |pool: PgPool| async move {
        let mut rows = dump(&pool).await;
        rows.retain(|row| !row.starts_with("import_") && !row.starts_with("_sqlx"));
        rows
    };
    let before = snapshot(pool.clone()).await;
    let (job, status) = setup.run().await;
    assert_eq!(status, ImportStatus::Succeeded);
    let after = snapshot(pool.clone()).await;
    assert_eq!(before, after);
    let found = items(&pool, job).await;
    let changed: Vec<&ImportItem> = found
        .iter()
        .filter(|item| item.status != ItemStatus::Unchanged)
        .collect();
    assert_eq!(changed.len(), 0, "{changed:#?}");
    assert_eq!(found.len(), 17);
}

#[sqlx::test]
async fn bitbucket_edits_update_and_kibotos_edits_win(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.run().await;
    setup
        .mock
        .edit(&format!("{APP}/pull-requests/1/activities"), |value| {
            for activity in value["page"].as_array_mut().unwrap() {
                if activity["comment"]["id"] == 101 {
                    activity["comment"]["text"] = json!("Why this change, really?");
                    activity["comment"]["updatedDate"] = json!(1_700_000_990_000_i64);
                }
            }
        });
    setup.mock.edit(&format!("{APP}/pull-requests/2/activities"), |value| {
        let page = value["page"].as_array_mut().unwrap();
        page.insert(0, json!({
            "id": 2005, "createdDate": 1_700_001_600_000_i64, "action": "COMMENTED", "commentAction": "ADDED",
            "user": { "name": "bob", "slug": "bob" },
            "comment": { "id": 202, "text": "Shipped.", "author": { "name": "bob", "slug": "bob" },
                         "createdDate": 1_700_001_600_000_i64, "updatedDate": 1_700_001_600_000_i64 }
        }));
    });
    sqlx::query("update pull_requests set title = 'Renamed in kibotos', updated_at = now() where number = 2")
        .execute(&pool)
        .await
        .unwrap();
    let (job, _) = setup.run().await;
    let found = items(&pool, job).await;
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#1").status,
        ItemStatus::Updated
    );
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#2").status,
        ItemStatus::Skipped
    );
    assert!(reason(&found, ItemKind::Pull, "PRJ/app#2").contains("changed in kibotos"));
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#3").status,
        ItemStatus::Unchanged
    );
    let bodies = text(&pool, "select body from pr_comments where body like 'Why%'").await;
    assert_eq!(bodies, ["Why this change, really?"]);
    let shipped = text(
        &pool,
        "select body from pr_comments where body = 'Shipped.'",
    )
    .await;
    assert_eq!(
        shipped.len(),
        0,
        "the kibotos-edited pull request is left alone"
    );
    let title = text(&pool, "select title from pull_requests where number = 2").await;
    assert_eq!(title, ["Renamed in kibotos"]);
    let comments: i64 = sqlx::query_scalar("select count(*) from pr_comments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(comments, 7, "no duplicates");
}

#[sqlx::test]
async fn a_taken_number_is_remapped_and_reported(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.run().await;
    let repo: i64 = sqlx::query_scalar("select id from repos where name = 'app'")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("insert into issues (repo_id, number, title) values ($1, 4, 'kibotos issue')")
        .bind(repo)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("update repos set next_number = 5 where id = $1")
        .bind(repo)
        .execute(&pool)
        .await
        .unwrap();
    setup.mock.edit(&format!("{APP}/pull-requests"), |value| {
        let mut fourth = value["page"][2].clone();
        fourth["id"] = json!(4);
        fourth["fromRef"]["displayId"] = json!("feature/other");
        fourth["fromRef"]["id"] = json!("refs/heads/feature/other");
        value["page"].as_array_mut().unwrap().insert(0, fourth);
    });
    setup
        .mock
        .edit(&format!("{APP}/pull-requests/4/activities"), |value| {
            *value = json!({ "page": [] });
        });
    let (job, _) = setup.run().await;
    let found = items(&pool, job).await;
    let fourth = item(&found, ItemKind::Pull, "PRJ/app#4");
    assert_eq!(fourth.status, ItemStatus::Imported);
    assert_eq!(fourth.reason.as_deref(), Some("PR 4 imported as #5"));
    assert_eq!(
        fourth.target,
        Some(ItemTarget::Pull {
            owner: "prj".to_owned(),
            repo: "app".to_owned(),
            number: 5
        })
    );
    let next: i64 = sqlx::query_scalar("select next_number from repos where id = $1")
        .bind(repo)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(next, 6);
}

#[sqlx::test]
async fn legacy_servers_bring_their_comment_tasks(pool: PgPool) {
    let setup = setup_with(&pool, Mock::legacy(TOKEN).await.unwrap(), Limits::default()).await;
    setup
        .mock
        .edit(&format!("{APP}/pull-requests/1/activities"), |value| {
            for activity in value["page"].as_array_mut().unwrap() {
                if activity["comment"]["id"] == 105 {
                    activity["comment"]["anchor"]["fromHash"] = json!("e".repeat(40));
                }
            }
        });
    assert_eq!(setup.run().await.1, ImportStatus::Succeeded);
    let unplaced = text(
        &pool,
        "select body from pr_comments where line is null and body like '`README.md:2`%'",
    )
    .await;
    assert_eq!(
        unplaced,
        ["`README.md:2`\n\nKeep this line?"],
        "a comment on a missing commit keeps its place as text"
    );
    let tasks = text(&pool, "select body from pr_tasks order by created_at").await;
    assert_eq!(
        tasks,
        [
            "Add a test for the redirect",
            "Restore the line",
            "Update the docs"
        ]
    );
}

#[sqlx::test]
async fn git_limits_and_kibotos_pushes_skip_git_but_not_pull_requests(pool: PgPool) {
    let tiny = Limits {
        git_timeout: Duration::from_secs(60),
        max_repo_bytes: 1,
    };
    let setup = setup_with(&pool, Mock::start(TOKEN).await.unwrap(), tiny).await;
    let (job, status) = setup.run_with(Some("app"), CancellationToken::new()).await;
    assert_eq!(status, ImportStatus::Succeeded);
    let found = items(&pool, job).await;
    let git = item(&found, ItemKind::Git, "PRJ/app");
    assert_eq!(git.status, ItemStatus::Failed);
    assert!(
        git.reason
            .as_deref()
            .unwrap_or_default()
            .contains("--import-max-repo-bytes"),
        "{git:?}"
    );
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#1").status,
        ItemStatus::Imported
    );

    sqlx::query("update repos set pushed_at = now() + interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let (job, _) = setup.run_with(Some("app"), CancellationToken::new()).await;
    let found = items(&pool, job).await;
    let git = item(&found, ItemKind::Git, "PRJ/app");
    assert_eq!(git.status, ItemStatus::Skipped);
    assert!(
        git.reason
            .as_deref()
            .unwrap_or_default()
            .contains("changed in kibotos since the last import")
    );
}

#[sqlx::test]
async fn a_401_mid_run_fails_the_job_and_keeps_finished_items(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.mock.fail(
        &format!("{APP}/pull-requests/2/activities"),
        &[Fault::Status(401)],
    );
    let (job, status) = setup.run().await;
    assert_eq!(status, ImportStatus::Failed);
    let row = imports::find(&pool, job).await.unwrap().unwrap();
    assert_eq!(
        row.error.as_deref(),
        Some("Bitbucket rejected the token (401)")
    );
    assert!(row.finished_at.is_some());
    let found = items(&pool, job).await;
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#1").status,
        ItemStatus::Imported
    );
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#2").status,
        ItemStatus::Failed
    );
    assert_eq!(
        item(&found, ItemKind::Pull, "PRJ/app#3").status,
        ItemStatus::Pending
    );
    let links: i64 = sqlx::query_scalar("select count(*) from import_links where kind = 'pull'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(links, 1);
}

#[sqlx::test]
async fn cancel_and_shutdown_stop_between_items(pool: PgPool) {
    let setup = setup(&pool).await;
    let stop = CancellationToken::new();
    stop.cancel();
    let (job, status) = setup.run_with(None, stop).await;
    assert_eq!(status, ImportStatus::Interrupted);
    let repos: i64 = sqlx::query_scalar("select count(*) from repos")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(repos, 0, "no repository started after the stop");
    assert_eq!(
        imports::find(&pool, job).await.unwrap().unwrap().status,
        ImportStatus::Interrupted
    );

    let request = Request::parse(setup.mock.url(), "PRJ", None).unwrap();
    let job = imports::create(
        &pool,
        NewJob {
            base_url: &request.base_url(),
            project: "PRJ",
            repo: None,
            via: ImportVia::Api,
            created_by: Some(setup.bob.id),
        },
    )
    .await
    .unwrap();
    imports::cancel(&pool, job.id).await.unwrap();
    let status = setup
        .engine
        .run(
            client(&setup.mock, TOKEN),
            job.id,
            None,
            request,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(status, ImportStatus::Canceled);
}

#[sqlx::test]
async fn a_user_named_like_the_project_fails_it(pool: PgPool) {
    let setup = setup(&pool).await;
    user(&pool, "prj").await;
    let (job, status) = setup.run().await;
    assert_eq!(status, ImportStatus::Failed);
    let row = imports::find(&pool, job).await.unwrap().unwrap();
    assert!(row.error.unwrap().contains("a kibotos user is named prj"));
    let found = items(&pool, job).await;
    assert_eq!(
        item(&found, ItemKind::Project, "PRJ").status,
        ItemStatus::Failed
    );
}

#[sqlx::test]
async fn a_repo_kibotos_already_has_is_skipped(pool: PgPool) {
    let setup = setup(&pool).await;
    let org = kibotos_db::orgs::create(
        &pool,
        kibotos_db::orgs::NewOrg {
            name: "prj",
            display_name: "",
            description: "",
        },
        setup.alice.id,
    )
    .await
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    kibotos_db::repos::insert(
        &mut conn,
        kibotos_db::repos::NewRepo {
            owner_id: org.id,
            name: "lib",
            description: "mine",
            visibility: kibotos_core::Visibility::Private,
        },
    )
    .await
    .unwrap();
    let (job, status) = setup.run().await;
    assert_eq!(status, ImportStatus::Succeeded);
    let found = items(&pool, job).await;
    assert!(
        reason(&found, ItemKind::Project, "PRJ").contains("reused the existing organization prj")
    );
    let lib = item(&found, ItemKind::Repo, "PRJ/lib");
    assert_eq!(lib.status, ItemStatus::Skipped);
    assert!(
        lib.reason
            .as_deref()
            .unwrap()
            .contains("exists in kibotos and was not imported")
    );
    assert_eq!(
        item(&found, ItemKind::Git, "PRJ/lib").status,
        ItemStatus::Skipped
    );
    assert_eq!(
        item(&found, ItemKind::Repo, "PRJ/app").status,
        ItemStatus::Imported
    );
}

fn commit_on(repo: &git2::Repository, from: &str, branch: &str) -> git2::Oid {
    let parent = repo
        .find_reference(&format!("refs/heads/{from}"))
        .unwrap()
        .peel_to_commit()
        .unwrap();
    let who = git2::Signature::now("Kibotos", "kibotos@example.com").unwrap();
    repo.commit(
        Some(&format!("refs/heads/{branch}")),
        &who,
        &who,
        "made in kibotos",
        &parent.tree().unwrap(),
        &[&parent],
    )
    .unwrap()
}

fn tip(repo: &git2::Repository, name: &str) -> Option<git2::Oid> {
    repo.find_reference(name).ok()?.target()
}

#[sqlx::test]
async fn a_branch_moved_in_kibotos_without_a_push_is_kept(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.run_with(Some("app"), CancellationToken::new()).await;
    let merged = commit_on(&setup.git("app"), "main", "main");
    let (job, _) = setup.run_with(Some("app"), CancellationToken::new()).await;
    let found = items(&pool, job).await;
    let git = item(&found, ItemKind::Git, "PRJ/app");
    assert_eq!(git.status, ItemStatus::Skipped, "{git:?}");
    assert_eq!(tip(&setup.git("app"), "refs/heads/main"), Some(merged));
}

#[sqlx::test]
async fn a_bitbucket_repo_edit_keeps_a_kibotos_push(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.run_with(Some("app"), CancellationToken::new()).await;
    let pushed = commit_on(&setup.git("app"), "main", "main");
    let side = commit_on(&setup.git("app"), "main", "kibotos-only");
    sqlx::query("update repos set pushed_at = now() where name = 'app'")
        .execute(&pool)
        .await
        .unwrap();
    setup.mock.edit(APP, |value| {
        value["description"] = json!("Edited on Bitbucket");
    });
    let (job, _) = setup.run_with(Some("app"), CancellationToken::new()).await;
    let found = items(&pool, job).await;
    assert_eq!(
        item(&found, ItemKind::Repo, "PRJ/app").status,
        ItemStatus::Updated
    );
    let git = item(&found, ItemKind::Git, "PRJ/app");
    assert_eq!(git.status, ItemStatus::Skipped, "{git:?}");
    let repo = setup.git("app");
    assert_eq!(tip(&repo, "refs/heads/main"), Some(pushed));
    assert_eq!(tip(&repo, "refs/heads/kibotos-only"), Some(side));
}

#[sqlx::test]
async fn a_re_run_leaves_a_pull_head_moved_in_kibotos(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.run_with(Some("app"), CancellationToken::new()).await;
    let repo = setup.git("app");
    let pushed = commit_on(&repo, "feature/login", "feature/login");
    repo.reference("refs/pull/1/head", pushed, true, "push")
        .unwrap();
    sqlx::query("update pull_requests set head_sha = $1, updated_at = now() where number = 1;")
        .bind(pushed.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("update repos set pushed_at = now() where name = 'app'")
        .execute(&pool)
        .await
        .unwrap();
    let (job, _) = setup.run_with(Some("app"), CancellationToken::new()).await;
    let found = items(&pool, job).await;
    assert_eq!(
        item(&found, ItemKind::Git, "PRJ/app").status,
        ItemStatus::Skipped
    );
    assert_eq!(tip(&repo, "refs/pull/1/head"), Some(pushed));
}

#[sqlx::test]
async fn a_visibility_change_made_in_kibotos_wins_over_a_bitbucket_edit(pool: PgPool) {
    let setup = setup(&pool).await;
    setup.run_with(Some("app"), CancellationToken::new()).await;
    sqlx::query("update repos set visibility = 'public', updated_at = now() where name = 'app'")
        .execute(&pool)
        .await
        .unwrap();
    setup.mock.edit(APP, |value| {
        value["description"] = json!("Edited on Bitbucket");
    });
    let (job, _) = setup.run_with(Some("app"), CancellationToken::new()).await;
    let found = items(&pool, job).await;
    let repo = item(&found, ItemKind::Repo, "PRJ/app");
    assert_eq!(repo.status, ItemStatus::Skipped, "{repo:?}");
    let row: (String, String) =
        sqlx::query_as("select visibility, description from repos where name = 'app'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(row, ("public".into(), "The main application".into()));
}

#[sqlx::test]
async fn rules_naming_punctuated_users_are_unchanged_on_a_re_run(pool: PgPool) {
    let setup = setup(&pool).await;
    for name in ["j.smith", "jo_ann", "jo-ann"] {
        user(&pool, name).await;
    }
    let people = json!([
        { "name": "jo-ann", "slug": "jo-ann" },
        { "name": "j.smith", "slug": "j.smith" },
        { "name": "jo_ann", "slug": "jo_ann" },
        { "name": "bob", "slug": "bob" }
    ]);
    setup.mock.edit(
        "/rest/branch-permissions/2.0/projects/PRJ/repos/app/restrictions",
        |value| value["page"][0]["users"] = people.clone(),
    );
    setup.mock.edit(
        "/rest/default-reviewers/1.0/projects/PRJ/repos/app/conditions",
        |value| value[0]["reviewers"] = people.clone(),
    );
    setup.run_with(Some("app"), CancellationToken::new()).await;
    let (job, _) = setup.run_with(Some("app"), CancellationToken::new()).await;
    let found = items(&pool, job).await;
    for kind in [ItemKind::BranchPermissions, ItemKind::DefaultReviewers] {
        let rules = item(&found, kind, "PRJ/app");
        assert_eq!(rules.status, ItemStatus::Unchanged, "{rules:?}");
    }
}

#[sqlx::test]
async fn a_user_who_types_someone_elses_email_gets_nothing_of_theirs(pool: PgPool) {
    let setup = setup(&pool).await;
    let mallory = user(&pool, "mallory").await;
    sqlx::query("update users set email = 'jane@corp.example' where id = $1")
        .bind(mallory.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(setup.run().await.1, ImportStatus::Succeeded);
    let roles: i64 = sqlx::query_scalar(
        "select (select count(*) from org_members where user_id = $1)
            + (select count(*) from collaborators where user_id = $1)",
    )
    .bind(mallory.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(roles, 0);
    let authored: i64 =
        sqlx::query_scalar("select count(*) from pull_requests where author_id = $1")
            .bind(mallory.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(authored, 0);
}

#[tokio::test]
async fn a_token_echoed_in_an_error_body_is_hidden_even_when_cut_short() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0; 4096];
            let _ = socket.read(&mut request).await;
            let body = format!(
                "{}authorization: Bearer {TOKEN}",
                "x".repeat(200 - "authorization: Bearer ".len() - 6)
            );
            let reply = format!(
                "HTTP/1.1 400 Bad Request\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let client = Client::new(Url::parse(&url).unwrap(), Secret::parse(TOKEN).unwrap()).unwrap();
    let err = client
        .get::<Value>(&format!("{API}/application-properties"), &[])
        .await
        .unwrap_err();
    let text = err.to_string();
    assert!(matches!(err, Error::Status(400, _)), "{err:?}");
    assert!(!text.contains(&TOKEN[..6]), "{text}");
}

#[tokio::test]
async fn mirror_refuses_objects_kibotos_refuses_on_push() {
    let mock = Mock::start(TOKEN).await.unwrap();
    let source = mock.repo("app");
    let git = |args: &[&str], input: &str| {
        use std::io::Write as _;
        let mut child = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(&source)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "x")
            .env("GIT_AUTHOR_EMAIL", "x@example.com")
            .env("GIT_COMMITTER_NAME", "x")
            .env("GIT_COMMITTER_EMAIL", "x@example.com")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let blob = git(&["hash-object", "-w", "--stdin"], "[core]\n");
    let tree = git(&["mktree"], &format!("100644 blob {blob}\t.git\n"));
    let evil = git(&["commit-tree", &tree, "-m", "evil"], "");
    git(&["update-ref", "refs/heads/evil", &evil], "");
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.init_bare("prj", "app", 1).await.unwrap();
    let url = format!("{}/scm/prj/app.git", mock.url());
    let err = store
        .mirror("prj", "app", &url, TOKEN, &Limits::default())
        .await
        .unwrap_err();
    assert!(matches!(err, kibotos_git::Error::Fetch(_)), "{err:?}");
    let repo = git2::Repository::open_bare(store.path("prj", "app").unwrap()).unwrap();
    assert_eq!(tip(&repo, "refs/heads/evil"), None);
}

#[tokio::test]
async fn preflight_names_the_url_bitbucket_clones_from() {
    let mock = Mock::start(TOKEN).await.unwrap();
    let alias = mock.url().replace("127.0.0.1", "localhost");
    for repo in [None, Some("app")] {
        let request = Request::parse(&alias, "PRJ", repo).unwrap();
        let client = Client::new(request.base.clone(), Secret::parse(TOKEN).unwrap()).unwrap();
        let refused = preflight(&client, &request).await.unwrap_err();
        assert_eq!(
            (refused.field(), refused.to_string()),
            (
                Some("url"),
                format!(
                    "Bitbucket's clone links use {}; run the import with that URL",
                    mock.url()
                )
            )
        );
    }
}

#[tokio::test]
async fn preflight_gives_up_on_an_unreachable_server_at_once() {
    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let request = Request::parse(&url, "PRJ", None).unwrap();
    let client = Client::new(request.base.clone(), Secret::parse(TOKEN).unwrap()).unwrap();
    let started = Instant::now();
    let refused = preflight(&client, &request).await.unwrap_err();
    assert!(matches!(refused, Refusal::Unreachable(_)), "{refused:?}");
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "{:?}",
        started.elapsed()
    );
}
