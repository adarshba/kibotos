use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_compression::tokio::bufread::GzipDecoder;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use git2::build::TreeUpdateBuilder;
use git2::{FileMode, Oid, Repository, Signature, Time};
use serde_json::{Map, Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::task::JoinHandle;

const FIXTURES: &str = include_str!("../fixtures/prj.json");
const EPOCH: i64 = 1_700_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Status(u16),
    Throttle(Option<u64>),
}

struct Shared {
    token: String,
    fixtures: Mutex<Map<String, Value>>,
    page_size: AtomicUsize,
    faults: Mutex<HashMap<String, VecDeque<Fault>>>,
    git_delay: Mutex<Duration>,
    repos: PathBuf,
    requests: AtomicUsize,
}

pub struct Mock {
    url: String,
    shared: Arc<Shared>,
    shas: BTreeMap<String, String>,
    task: JoinHandle<()>,
    _dir: TempDir,
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Mock {
    pub async fn start(token: &str) -> io::Result<Self> {
        Self::serve(SocketAddr::from(([127, 0, 0, 1], 0)), token).await
    }

    pub async fn legacy(token: &str) -> io::Result<Self> {
        let mock = Self::start(token).await?;
        mock.edit("/rest/api/1.0/application-properties", |value| {
            value["version"] = json!("7.1.0");
        });
        mock.edit(
            "/rest/api/1.0/projects/PRJ/repos/app/pull-requests/1/activities",
            |value| {
                for activity in value["page"].as_array_mut().into_iter().flatten() {
                    let comment = &mut activity["comment"];
                    if comment["id"] == 105 {
                        comment["tasks"] = json!([{
                            "id": 9001, "text": "Restore the line", "state": "OPEN",
                            "author": { "name": "bob", "slug": "bob", "displayName": "Bob Brown" },
                            "createdDate": 1_700_000_550_000_i64
                        }]);
                    }
                }
            },
        );
        Ok(mock)
    }

    pub async fn serve(addr: SocketAddr, token: &str) -> io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let repos = dir.path().join("prj");
        let shas = tokio::task::spawn_blocking({
            let repos = repos.clone();
            move || build(&repos)
        })
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
        let listener = TcpListener::bind(addr).await?;
        let url = format!("http://{}", listener.local_addr()?);
        let mut text = FIXTURES.replace("{{base}}", &url);
        for (name, sha) in &shas {
            text = text.replace(&format!("{{{{{name}}}}}"), sha);
        }
        let fixtures: Map<String, Value> = serde_json::from_str(&text).map_err(io::Error::other)?;
        let shared = Arc::new(Shared {
            token: token.to_owned(),
            fixtures: Mutex::new(fixtures),
            page_size: AtomicUsize::new(0),
            faults: Mutex::default(),
            git_delay: Mutex::default(),
            repos: dir.path().to_owned(),
            requests: AtomicUsize::new(0),
        });
        let app = Router::new().fallback(handle).with_state(shared.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            url,
            shared,
            shas,
            task,
            _dir: dir,
        })
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    #[must_use]
    pub fn sha(&self, name: &str) -> &str {
        self.shas.get(name).map_or("", String::as_str)
    }

    pub fn page_size(&self, size: usize) {
        self.shared.page_size.store(size, Ordering::SeqCst);
    }

    pub fn fail(&self, path: &str, faults: &[Fault]) {
        locked(&self.shared.faults)
            .entry(path.to_owned())
            .or_default()
            .extend(faults);
    }

    pub fn edit(&self, path: &str, change: impl FnOnce(&mut Value)) {
        let mut fixtures = locked(&self.shared.fixtures);
        change(fixtures.entry(path.to_owned()).or_insert(Value::Null));
    }

    pub fn slow_git(&self, delay: Duration) {
        *locked(&self.shared.git_delay) = delay;
    }

    #[must_use]
    pub fn requests(&self) -> usize {
        self.shared.requests.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn repo(&self, name: &str) -> PathBuf {
        self.shared.repos.join("prj").join(format!("{name}.git"))
    }
}

fn errors(status: StatusCode, message: &str) -> Response {
    (
        status,
        axum::Json(json!({ "errors": [{ "message": message }] })),
    )
        .into_response()
}

async fn handle(
    State(shared): State<Arc<Shared>>,
    method: Method,
    uri: Uri,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    shared.requests.fetch_add(1, Ordering::SeqCst);
    let bearer = format!("Bearer {}", shared.token);
    if headers
        .get(header::AUTHORIZATION)
        .is_none_or(|value| value.as_bytes() != bearer.as_bytes())
    {
        return errors(
            StatusCode::UNAUTHORIZED,
            "Authentication failed. Please check your credentials and try again.",
        );
    }
    let path = uri.path();
    if let Some(rest) = path.strip_prefix("/scm/") {
        let delay = *locked(&shared.git_delay);
        tokio::time::sleep(delay).await;
        return git(&shared.repos, rest, &method, &query, &headers, body)
            .await
            .unwrap_or_else(|err| errors(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()));
    }
    let fault = locked(&shared.faults)
        .get_mut(path)
        .and_then(VecDeque::pop_front);
    match fault {
        Some(Fault::Status(code)) => {
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            return errors(status, "fault");
        }
        Some(Fault::Throttle(after)) => {
            let mut res = errors(StatusCode::TOO_MANY_REQUESTS, "rate limited");
            if let Some(after) = after {
                res.headers_mut().insert(header::RETRY_AFTER, after.into());
            }
            return res;
        }
        None => {}
    }
    let Some(value) = locked(&shared.fixtures).get(path).cloned() else {
        return errors(StatusCode::NOT_FOUND, &format!("{path} does not exist"));
    };
    let Some(items) = value.get("page").and_then(Value::as_array) else {
        return axum::Json(value).into_response();
    };
    let number = |key: &str, default: usize| {
        query
            .get(key)
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let forced = shared.page_size.load(Ordering::SeqCst);
    let mut limit = number("limit", 25).max(1);
    if forced > 0 {
        limit = limit.min(forced);
    }
    let start = number("start", 0).min(items.len());
    let end = (start + limit).min(items.len());
    let last = end >= items.len();
    let mut page = json!({
        "values": items[start..end],
        "size": end - start,
        "start": start,
        "limit": limit,
        "isLastPage": last,
    });
    if !last {
        page["nextPageStart"] = json!(end);
    }
    axum::Json(page).into_response()
}

fn pkt(line: &str) -> String {
    format!("{:04x}{line}", line.len() + 4)
}

async fn git(
    root: &Path,
    rest: &str,
    method: &Method,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
    body: Bytes,
) -> io::Result<Response> {
    let (repo, action) = rest
        .split_once(".git/")
        .ok_or_else(|| io::Error::other("not a repository path"))?;
    let safe = repo.split('/').count() == 2
        && repo.split('/').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
                && part != ".."
        });
    if !safe {
        return Ok(errors(StatusCode::NOT_FOUND, "no such repository"));
    }
    let dir = root.join(format!("{repo}.git"));
    let protocol = headers
        .get("git-protocol")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let mut command = Command::new("git");
    command
        .env_clear()
        .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_PROTOCOL", &protocol)
        .args(["upload-pack", "--stateless-rpc"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match (method, action) {
        (&Method::GET, "info/refs")
            if query.get("service").map(String::as_str) == Some("git-upload-pack") =>
        {
            let output = command
                .arg("--advertise-refs")
                .arg(&dir)
                .stdin(Stdio::null())
                .output()
                .await?;
            let mut body = pkt("# service=git-upload-pack\n").into_bytes();
            body.extend_from_slice(b"0000");
            body.extend_from_slice(&output.stdout);
            Ok((
                [(
                    header::CONTENT_TYPE,
                    "application/x-git-upload-pack-advertisement",
                )],
                body,
            )
                .into_response())
        }
        (&Method::POST, "git-upload-pack") => {
            let request = if headers
                .get(header::CONTENT_ENCODING)
                .is_some_and(|value| value.as_bytes() == b"gzip")
            {
                let mut plain = Vec::new();
                GzipDecoder::new(&body[..]).read_to_end(&mut plain).await?;
                plain
            } else {
                body.to_vec()
            };
            let mut child = command.arg(&dir).stdin(Stdio::piped()).spawn()?;
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| io::Error::other("no stdin"))?;
            let feed = tokio::spawn(async move {
                let _ = stdin.write_all(&request).await;
            });
            let output = child.wait_with_output().await?;
            let _ = feed.await;
            Ok((
                [(header::CONTENT_TYPE, "application/x-git-upload-pack-result")],
                Body::from(output.stdout),
            )
                .into_response())
        }
        _ => Ok(errors(StatusCode::NOT_FOUND, "only upload-pack is served")),
    }
}

fn commit(
    repo: &Repository,
    parents: &[Oid],
    files: &[(&str, Option<&str>)],
    at: i64,
    message: &str,
) -> Result<Oid, git2::Error> {
    let base = match parents.first() {
        Some(parent) => repo.find_commit(*parent)?.tree()?,
        None => repo.find_tree(repo.treebuilder(None)?.write()?)?,
    };
    let mut update = TreeUpdateBuilder::new();
    for (path, content) in files {
        match content {
            Some(text) => update.upsert(*path, repo.blob(text.as_bytes())?, FileMode::Blob),
            None => update.remove(*path),
        };
    }
    let tree = repo.find_tree(update.create_updated(repo, &base)?)?;
    let who = Signature::new(
        "Alice Adams",
        "alice@example.com",
        &Time::new(EPOCH + at, 0),
    )?;
    let parents = parents
        .iter()
        .map(|oid| repo.find_commit(*oid))
        .collect::<Result<Vec<_>, _>>()?;
    repo.commit(
        None,
        &who,
        &who,
        message,
        &tree,
        &parents.iter().collect::<Vec<_>>(),
    )
}

fn build(root: &Path) -> Result<BTreeMap<String, String>, git2::Error> {
    let mut shas = BTreeMap::new();
    let app = Repository::init_bare(root.join("app.git"))?;
    let readme = "# App\nline two\nline three\n";
    let base = commit(&app, &[], &[("README.md", Some(readme))], 0, "Start")?;
    let feature = commit(
        &app,
        &[base],
        &[
            ("README.md", Some("# App\nline three\n")),
            ("src/main.rs", Some("fn main() {}\n")),
        ],
        100,
        "Add the login page",
    )?;
    let fix = commit(
        &app,
        &[base],
        &[("src/lib.rs", Some("pub fn safe() {}\n"))],
        200,
        "Stop the crash",
    )?;
    let merge = commit(
        &app,
        &[base, fix],
        &[("src/lib.rs", Some("pub fn safe() {}\n"))],
        300,
        "Merge pull request #2 in PRJ/app from bugfix/crash to main",
    )?;
    let tip = commit(
        &app,
        &[merge],
        &[("CHANGELOG.md", Some("- fixed the crash\n"))],
        400,
        "Changelog",
    )?;
    let fork = commit(
        &app,
        &[base],
        &[("fork.txt", Some("from a fork\n"))],
        500,
        "Fork work",
    )?;
    let preview = commit(&app, &[tip, feature], &[], 600, "Automatic merge preview")?;
    for (name, oid) in [
        ("refs/heads/main", tip),
        ("refs/heads/feature/login", feature),
        ("refs/heads/release/1.x", tip),
        ("refs/tags/v1.0", base),
        ("refs/pull-requests/1/from", feature),
        ("refs/pull-requests/1/merge", preview),
        ("refs/pull-requests/2/from", fix),
        ("refs/pull-requests/3/from", fork),
    ] {
        app.reference(name, oid, true, "fixture")?;
    }
    let who = Signature::new(
        "Alice Adams",
        "alice@example.com",
        &Time::new(EPOCH + 700, 0),
    )?;
    app.tag(
        "v1.1",
        &app.find_object(merge, None)?,
        &who,
        "Release 1.1",
        true,
    )?;
    app.set_head("refs/heads/main")?;
    for (name, oid) in [
        ("root", base),
        ("feat1", feature),
        ("fix", fix),
        ("merge", merge),
        ("main2", tip),
        ("fork", fork),
        ("preview", preview),
    ] {
        shas.insert(format!("app:{name}"), oid.to_string());
    }
    let lib = Repository::init_bare(root.join("lib.git"))?;
    let start = commit(&lib, &[], &[("lib.txt", Some("shared\n"))], 50, "Start lib")?;
    lib.reference("refs/heads/main", start, true, "fixture")?;
    lib.set_head("refs/heads/main")?;
    shas.insert("lib:root".to_owned(), start.to_string());
    Ok(shas)
}
