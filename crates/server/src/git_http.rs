use std::io::{self, Cursor};
use std::pin::Pin;
use std::time::Duration;

use async_compression::tokio::bufread::GzipDecoder;
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{StreamExt, TryStreamExt};
use kibotos_git::{Mode, Service};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::ChildStdin;
use tokio::sync::mpsc;
use tokio_util::io::{ReaderStream, StreamReader};
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::AppError;

const NEGOTIATION_DEADLINE: Duration = Duration::from_mins(2);

pub fn held<R, K>(reader: R, keep: K, stall: Duration) -> Body
where
    R: AsyncRead + Send + Unpin + 'static,
    K: Send + 'static,
{
    let (chunks, received) = mpsc::channel::<io::Result<Bytes>>(1);
    tokio::spawn(async move {
        let _keep = keep;
        let mut read = ReaderStream::new(reader);
        while let Some(chunk) = read.next().await {
            if !matches!(
                tokio::time::timeout(stall, chunks.send(chunk)).await,
                Ok(Ok(()))
            ) {
                return;
            }
        }
    });
    Body::from_stream(futures_util::stream::unfold(
        received,
        |mut received| async move { received.recv().await.map(|chunk| (chunk, received)) },
    ))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Advertise {
    /// git-upload-pack to fetch, git-receive-pack to push
    service: Option<String>,
}

pub fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(info_refs))
        .routes(routes!(upload_pack))
        .routes(routes!(receive_pack))
}

#[utoipa::path(
    get,
    path = "/{owner}/{repo}/info/refs",
    tag = "git",
    security((), ("basic" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("repo" = String, Path, description = "Repository name, with or without .git"),
        Advertise,
    ),
    responses(
        (status = 200, description = "Ref advertisement for git's smart HTTP protocol", content_type = "application/x-git-upload-pack-advertisement", body = Vec<u8>),
        (status = 400, description = "service missing (dumb HTTP is not served) or unknown", content_type = "text/plain", body = String),
        (status = 401, description = "credentials missing or wrong; anonymous clients also get this for a private or missing repository and for any push", content_type = "text/plain", body = String),
        (status = 403, description = "your role or token scope does not allow this service", content_type = "text/plain", body = String),
        (status = 404, description = "repository not found", content_type = "text/plain", body = String),
    )
)]
pub async fn info_refs(
    State(state): State<AppState>,
    Path((owner, repo)): Path<(String, String)>,
    Query(query): Query<Advertise>,
    headers: HeaderMap,
) -> Response {
    let service = match query.service.as_deref() {
        None => Err(AppError::BadRequest(
            "dumb HTTP is not supported; use git over smart HTTP".to_owned(),
        )),
        Some(name) => Service::parse(name)
            .ok_or_else(|| AppError::BadRequest(format!("unknown service {name:?}"))),
    };
    match service {
        Ok(service) => serve(&state, &owner, &repo, service, &headers, None).await,
        Err(err) => refuse(&err),
    }
}

#[utoipa::path(
    post,
    path = "/{owner}/{repo}/git-upload-pack",
    tag = "git",
    security((), ("basic" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("repo" = String, Path, description = "Repository name, with or without .git"),
    ),
    request_body(content = Vec<u8>, content_type = "application/x-git-upload-pack-request", description = "Fetch negotiation, optionally with Content-Encoding: gzip"),
    responses(
        (status = 200, description = "Pack stream", content_type = "application/x-git-upload-pack-result", body = Vec<u8>),
        (status = 401, description = "credentials missing or wrong", content_type = "text/plain", body = String),
        (status = 403, description = "your token scope does not allow reading", content_type = "text/plain", body = String),
        (status = 404, description = "repository not found", content_type = "text/plain", body = String),
        (status = 415, description = "wrong Content-Type or an encoding other than gzip", content_type = "text/plain", body = String),
    )
)]
pub async fn upload_pack(
    State(state): State<AppState>,
    Path((owner, repo)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    serve(
        &state,
        &owner,
        &repo,
        Service::UploadPack,
        &headers,
        Some(body),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/{owner}/{repo}/git-receive-pack",
    tag = "git",
    security(("basic" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("repo" = String, Path, description = "Repository name, with or without .git"),
    ),
    request_body(content = Vec<u8>, content_type = "application/x-git-receive-pack-request", description = "Ref updates and pack, optionally with Content-Encoding: gzip"),
    responses(
        (status = 200, description = "Push report; hook refusals arrive inside it as remote: lines", content_type = "application/x-git-receive-pack-result", body = Vec<u8>),
        (status = 401, description = "credentials missing or wrong", content_type = "text/plain", body = String),
        (status = 403, description = "below developer, or the token lacks repo:write", content_type = "text/plain", body = String),
        (status = 404, description = "repository not found", content_type = "text/plain", body = String),
        (status = 415, description = "wrong Content-Type or an encoding other than gzip", content_type = "text/plain", body = String),
    )
)]
pub async fn receive_pack(
    State(state): State<AppState>,
    Path((owner, repo)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    serve(
        &state,
        &owner,
        &repo,
        Service::ReceivePack,
        &headers,
        Some(body),
    )
    .await
}

async fn serve(
    state: &AppState,
    owner: &str,
    repo: &str,
    service: Service,
    headers: &HeaderMap,
    body: Option<Body>,
) -> Response {
    let name = repo.strip_suffix(".git").unwrap_or(repo);
    match spawn(state, owner, name, service, headers, body).await {
        Ok(response) => response,
        Err(err) => {
            match &err {
                AppError::Unauthenticated | AppError::NotFound => {
                    tracing::debug!(owner, name, service = service.as_str(), %err, "git request refused");
                }
                AppError::Internal(_) => {}
                _ => {
                    tracing::info!(owner, name, service = service.as_str(), %err, "git request refused");
                }
            }
            refuse(&err)
        }
    }
}

async fn spawn(
    state: &AppState,
    owner: &str,
    name: &str,
    service: Service,
    headers: &HeaderMap,
    body: Option<Body>,
) -> Result<Response, AppError> {
    let auth = auth::basic(headers, state).await?;
    let access = authorize(state, auth.as_ref(), owner, name, service).await?;
    let repo = access.repo;
    let gzip = match &body {
        Some(_) => request_encoding(headers, service)?,
        None => false,
    };

    let protocol = headers
        .get("git-protocol")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.split(':').any(|part| part == "version=2"));
    let repo_id = repo.id.to_string();
    let user_id = auth
        .as_ref()
        .map_or_else(String::new, |auth| auth.user.id.to_string());
    let bin = state.hook.bin.to_string_lossy();
    let data_dir = state.hook.data_dir.to_string_lossy();
    let mut env = Vec::new();
    if protocol {
        env.push(("GIT_PROTOCOL", "version=2"));
    }
    if service == Service::ReceivePack {
        state.repos.ensure_hooks(&repo.owner, &repo.name).await?;
        env.extend([
            ("KIBOTOS_BIN", &*bin),
            ("KIBOTOS_DATABASE_URL", state.hook.database_url.as_str()),
            ("KIBOTOS_REPO_ID", repo_id.as_str()),
            ("KIBOTOS_USER_ID", user_id.as_str()),
            ("KIBOTOS_DATA_DIR", &*data_dir),
        ]);
    }
    let mode = if body.is_some() {
        Mode::Stateless
    } else {
        Mode::Advertise
    };
    let permit = state
        .git_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(AppError::internal)?;
    let mut child = state
        .repos
        .spawn(&repo.owner, &repo.name, service, mode, &env)?;
    tracing::info!(
        repo = repo.id,
        user = auth.as_ref().map(|auth| auth.user.id),
        service = service.as_str(),
        advertise = body.is_none(),
        "git over http"
    );

    if let Some(stderr) = child.stderr.take() {
        let repo = repo.id;
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tracing::warn!(repo, service = service.as_str(), line, "git stderr");
            }
        });
    }
    if let (Some(body), Some(stdin)) = (body, child.stdin.take()) {
        let deadline = (service == Service::UploadPack).then_some(NEGOTIATION_DEADLINE);
        tokio::spawn(feed(body, stdin, gzip, repo.id, state.git_stall, deadline));
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::internal("git has no stdout"))?;
    let prefix = match mode {
        Mode::Advertise if !protocol => {
            let line = format!("# service={}\n", service.as_str());
            format!("{:04x}{line}0000", line.len() + 4).into_bytes()
        }
        _ => Vec::new(),
    };
    let reader = Cursor::new(prefix).chain(stdout);
    let suffix = if mode == Mode::Advertise {
        "advertisement"
    } else {
        "result"
    };
    Ok((
        [
            (
                header::CONTENT_TYPE,
                format!("application/x-{}-{suffix}", service.as_str()),
            ),
            (header::CACHE_CONTROL, "no-cache".to_owned()),
        ],
        held(reader, (child, permit), state.git_stall),
    )
        .into_response())
}

async fn authorize(
    state: &AppState,
    auth: Option<&Auth>,
    owner: &str,
    name: &str,
    service: Service,
) -> Result<kibotos_db::repos::RepoAccess, AppError> {
    let found = auth::repo(state, auth, owner, name, service.action()).await;
    match (auth, found) {
        (None, Err(AppError::NotFound | AppError::Forbidden)) => Err(AppError::Unauthenticated),
        (_, found) => found,
    }
}

fn request_encoding(headers: &HeaderMap, service: Service) -> Result<bool, AppError> {
    let wanted = format!("application/x-{}-request", service.as_str());
    if headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        != Some(wanted.as_str())
    {
        return Err(AppError::UnsupportedMedia(
            "Content-Type must be the git request type",
        ));
    }
    match headers
        .get(header::CONTENT_ENCODING)
        .map(HeaderValue::as_bytes)
    {
        None | Some(b"identity") => Ok(false),
        Some(b"gzip" | b"x-gzip") => Ok(true),
        Some(_) => Err(AppError::UnsupportedMedia(
            "only gzip request bodies are accepted",
        )),
    }
}

async fn feed(
    body: Body,
    mut stdin: ChildStdin,
    gzip: bool,
    repo: i64,
    stall: Duration,
    deadline: Option<Duration>,
) {
    let reader = StreamReader::new(body.into_data_stream().map_err(io::Error::other));
    let mut reader: Pin<Box<dyn AsyncRead + Send>> = if gzip {
        Box::pin(GzipDecoder::new(reader))
    } else {
        Box::pin(reader)
    };
    let quiet = || io::Error::new(io::ErrorKind::TimedOut, "the client stopped sending");
    let copied = async {
        let mut buf = vec![0; 64 * 1024];
        loop {
            let read = tokio::time::timeout(stall, reader.read(&mut buf))
                .await
                .map_err(|_| quiet())??;
            if read == 0 {
                return Ok(());
            }
            stdin.write_all(&buf[..read]).await?;
        }
    };
    let copied = match deadline {
        Some(deadline) => tokio::time::timeout(deadline, copied)
            .await
            .unwrap_or_else(|_| Err(quiet())),
        None => copied.await,
    };
    if let Err(err) = copied {
        tracing::info!(repo, %err, "git request body ended early");
    }
}

fn refuse(err: &AppError) -> Response {
    let message = match err {
        AppError::Unauthenticated => {
            "authentication required: use your username and a personal access token as the password"
                .to_owned()
        }
        AppError::Forbidden => {
            "permission denied: your role or token scope does not allow this".to_owned()
        }
        AppError::NotFound => "repository not found".to_owned(),
        AppError::Internal(source) => {
            tracing::error!(err = %source, "git request failed");
            "internal error".to_owned()
        }
        other => other.to_string(),
    };
    let mut response = (err.status(), format!("{message}\n")).into_response();
    if err.status() == StatusCode::UNAUTHORIZED {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Basic realm=\"kibotos\", charset=\"UTF-8\""),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use async_compression::tokio::write::GzipEncoder;
    use axum::http::{Method, Request};
    use axum_extra::headers::{Authorization, HeaderMapExt};
    use sqlx::PgPool;
    use tokio::io::AsyncWriteExt;

    use super::*;
    use crate::api::testing::{Raw, TestApp};

    struct Git {
        method: Method,
        uri: String,
        login: Option<(String, String)>,
        headers: Vec<(&'static str, &'static str)>,
        body: Vec<u8>,
    }

    fn fetch(path: &str) -> Git {
        Git {
            method: Method::GET,
            uri: format!("{path}/info/refs?service=git-upload-pack"),
            login: None,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn push(path: &str) -> Git {
        Git {
            uri: format!("{path}/info/refs?service=git-receive-pack"),
            ..fetch(path)
        }
    }

    impl Git {
        fn login(mut self, user: &str, password: &str) -> Self {
            self.login = Some((user.to_owned(), password.to_owned()));
            self
        }

        fn header(mut self, name: &'static str, value: &'static str) -> Self {
            self.headers.push((name, value));
            self
        }

        async fn send(self, app: &TestApp) -> Raw {
            let mut req = Request::builder()
                .method(self.method)
                .uri(self.uri)
                .body(Body::from(self.body))
                .unwrap();
            if let Some((user, password)) = &self.login {
                req.headers_mut()
                    .typed_insert(Authorization::basic(user, password));
            }
            for (name, value) in self.headers {
                req.headers_mut()
                    .insert(name, HeaderValue::from_static(value));
            }
            app.request(req).await
        }
    }

    fn assert_refused(reply: &Raw, status: StatusCode, message: &str) {
        assert_eq!(reply.status, status, "{}", reply.text());
        assert_eq!(
            reply.header(header::CONTENT_TYPE),
            "text/plain; charset=utf-8"
        );
        assert!(reply.text().contains(message), "{}", reply.text());
        assert_eq!(
            reply.headers.contains_key(header::WWW_AUTHENTICATE),
            status == StatusCode::UNAUTHORIZED
        );
    }

    async fn collaborate(app: &TestApp, repo: &str, username: &str, role: &str) {
        sqlx::query(
            "insert into collaborators (repo_id, user_id, role) \
             select r.id, u.id, $3 from repos r, owners u where r.name = $1 and u.name = $2",
        )
        .bind(repo)
        .bind(username)
        .bind(role)
        .execute(&app.state.db)
        .await
        .unwrap();
    }

    #[sqlx::test]
    async fn info_refs_needs_a_known_service(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "open", "public").await;
        let mut dumb = fetch("/alice/open.git");
        dumb.uri = "/alice/open.git/info/refs".to_owned();
        assert_refused(&dumb.send(&app).await, StatusCode::BAD_REQUEST, "dumb HTTP");
        let mut unknown = fetch("/alice/open.git");
        unknown.uri = "/alice/open.git/info/refs?service=git-upload-archive".to_owned();
        assert_refused(
            &unknown.send(&app).await,
            StatusCode::BAD_REQUEST,
            "unknown service",
        );
    }

    #[sqlx::test]
    async fn anonymous_clients_fetch_public_repos_and_nothing_else(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "open", "public").await;
        app.repo(&alice, "secret", "private").await;

        for path in ["/alice/open.git", "/alice/open"] {
            let reply = fetch(path).send(&app).await;
            assert_eq!(reply.status, StatusCode::OK, "{path}: {}", reply.text());
            assert_eq!(
                reply.header(header::CONTENT_TYPE),
                "application/x-git-upload-pack-advertisement"
            );
            assert_eq!(reply.header(header::CACHE_CONTROL), "no-cache");
            assert!(
                reply
                    .text()
                    .starts_with("001e# service=git-upload-pack\n0000"),
                "{}",
                reply.text()
            );
        }
        for refused in [
            fetch("/alice/secret.git"),
            fetch("/alice/missing.git"),
            fetch("/nobody/missing.git"),
            push("/alice/open.git"),
            push("/alice/secret.git"),
        ] {
            let uri = refused.uri.clone();
            let reply = refused.send(&app).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{uri}");
            assert_refused(&reply, StatusCode::UNAUTHORIZED, "personal access token");
        }
    }

    #[sqlx::test]
    async fn session_cookies_do_not_sign_in_git(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "secret", "private").await;
        let mut req = Request::get("/alice/secret.git/info/refs?service=git-upload-pack")
            .body(Body::empty())
            .unwrap();
        req.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("kibotos_session={alice}")).unwrap(),
        );
        assert_eq!(app.request(req).await.status, StatusCode::UNAUTHORIZED);
    }

    #[sqlx::test]
    async fn protocol_v2_skips_the_service_header(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "open", "public").await;
        let reply = fetch("/alice/open.git")
            .header("git-protocol", "version=2")
            .send(&app)
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(
            reply.text().starts_with("000eversion 2\n"),
            "{}",
            reply.text()
        );
    }

    #[sqlx::test]
    async fn bad_credentials_are_refused_before_the_repo_is_looked_up(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "open", "public").await;
        let bobs = app.token(&bob, &["repo:write"]).await;

        let mut bearer = fetch("/alice/open.git");
        bearer.headers.push(("authorization", "Bearer kbt_x"));
        let mut garbage = fetch("/alice/open.git");
        garbage.headers.push(("authorization", "Basic !!!"));
        let unknown = format!("kbt_{}", crate::auth::secret());
        for refused in [
            bearer,
            garbage,
            fetch("/alice/open.git").login("alice", crate::api::testing::PASSWORD),
            fetch("/alice/open.git").login("alice", &unknown),
            fetch("/alice/open.git").login("alice", &bobs),
            fetch("/alice/missing.git").login("alice", &unknown),
        ] {
            let uri = refused.uri.clone();
            let reply = refused.send(&app).await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{uri}");
            assert!(reply.headers.contains_key(header::WWW_AUTHENTICATE));
        }
        let reply = fetch("/alice/open.git")
            .login("bob", &bobs)
            .send(&app)
            .await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "the owner of the token signs in"
        );
    }

    #[sqlx::test]
    async fn scopes_and_roles_gate_fetch_and_push(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.repo(&alice, "secret", "private").await;
        app.repo(&alice, "open", "public").await;
        let read = app.token(&alice, &["repo:read"]).await;
        let write = app.token(&alice, &["repo:write"]).await;
        app.make_admin("alice").await;
        let admin_only = app.token(&alice, &["admin"]).await;
        let bobs = app.token(&bob, &["repo:write"]).await;

        let ok = fetch("/alice/secret.git")
            .login("alice", &read)
            .send(&app)
            .await;
        assert_eq!(ok.status, StatusCode::OK);
        let ok = push("/alice/secret.git")
            .login("alice", &write)
            .send(&app)
            .await;
        assert_eq!(ok.status, StatusCode::OK, "{}", ok.text());
        assert_eq!(
            ok.header(header::CONTENT_TYPE),
            "application/x-git-receive-pack-advertisement"
        );
        assert!(
            ok.text()
                .starts_with("001f# service=git-receive-pack\n0000")
        );

        for (refused, status) in [
            (
                push("/alice/secret.git").login("alice", &read),
                StatusCode::FORBIDDEN,
            ),
            (
                fetch("/alice/secret.git").login("alice", &admin_only),
                StatusCode::FORBIDDEN,
            ),
            (
                fetch("/alice/secret.git").login("bob", &bobs),
                StatusCode::NOT_FOUND,
            ),
            (
                push("/alice/secret.git").login("bob", &bobs),
                StatusCode::NOT_FOUND,
            ),
            (
                push("/alice/open.git").login("bob", &bobs),
                StatusCode::FORBIDDEN,
            ),
            (
                fetch("/alice/missing.git").login("alice", &read),
                StatusCode::NOT_FOUND,
            ),
        ] {
            let uri = refused.uri.clone();
            let reply = refused.send(&app).await;
            let message = if status == StatusCode::NOT_FOUND {
                "repository not found"
            } else {
                "permission denied"
            };
            assert_eq!(reply.status, status, "{uri}");
            assert_refused(&reply, status, message);
        }

        collaborate(&app, "secret", "bob", "reporter").await;
        let reply = push("/alice/secret.git")
            .login("bob", &bobs)
            .send(&app)
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "reporters cannot push");
        sqlx::query("update collaborators set role = 'developer'")
            .execute(&app.state.db)
            .await
            .unwrap();
        let reply = push("/alice/secret.git")
            .login("bob", &bobs)
            .send(&app)
            .await;
        assert_eq!(reply.status, StatusCode::OK, "developers push");
    }

    #[sqlx::test]
    async fn a_repo_whose_directory_is_gone_is_not_found(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        let token = app.token(&alice, &["repo:write"]).await;
        std::fs::remove_dir_all(app.dir.path().join("repos/alice/kibotos.git")).unwrap();
        for request in [fetch("/alice/kibotos.git"), push("/alice/kibotos.git")] {
            let reply = request.login("alice", &token).send(&app).await;
            assert_refused(&reply, StatusCode::NOT_FOUND, "repository not found");
        }
    }

    #[sqlx::test]
    async fn push_advertisement_restores_missing_hooks(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        let token = app.token(&alice, &["repo:write"]).await;
        let hooks = app.dir.path().join("repos/alice/kibotos.git/hooks");
        std::fs::remove_file(hooks.join("pre-receive")).unwrap();
        std::fs::remove_file(hooks.join("post-receive")).unwrap();

        let reply = push("/alice/kibotos.git")
            .login("alice", &token)
            .send(&app)
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert!(hooks.join("pre-receive").exists());
        assert!(hooks.join("post-receive").exists());
    }

    fn post(path: &str, service: &str, body: Vec<u8>) -> Git {
        Git {
            method: Method::POST,
            uri: format!("{path}/{service}"),
            login: None,
            headers: Vec::new(),
            body,
        }
    }

    fn want(commit: &str) -> Vec<u8> {
        format!("0032want {commit}\n00000009done\n").into_bytes()
    }

    #[sqlx::test]
    async fn posts_need_the_git_content_type_and_a_known_encoding(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "open", "public").await;
        let token = app.token(&alice, &["repo:write"]).await;
        for request in [
            post("/alice/open.git", "git-upload-pack", Vec::new()),
            post("/alice/open.git", "git-upload-pack", Vec::new())
                .header("content-type", "application/x-git-receive-pack-request"),
            post("/alice/open.git", "git-upload-pack", Vec::new())
                .header("content-type", "application/x-git-upload-pack-request")
                .header("content-encoding", "br"),
            post("/alice/open.git", "git-receive-pack", Vec::new())
                .login("alice", &token)
                .header("content-type", "application/json"),
        ] {
            let uri = request.uri.clone();
            let reply = request.send(&app).await;
            assert_eq!(reply.status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{uri}");
            assert_refused(&reply, StatusCode::UNSUPPORTED_MEDIA_TYPE, "");
        }
        let reply = post("/alice/open.git", "git-receive-pack", Vec::new())
            .header("content-type", "application/x-git-receive-pack-request")
            .send(&app)
            .await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "anonymous push");
    }

    #[sqlx::test]
    async fn upload_pack_streams_a_pack_for_plain_and_gzip_requests(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "open", "public").await;
        let commit = app.commit("alice", "open", "main", &[("README.md", b"hi")]);

        let mut gzipped = GzipEncoder::new(Vec::new());
        gzipped.write_all(&want(&commit)).await.unwrap();
        gzipped.shutdown().await.unwrap();
        for request in [
            post("/alice/open.git", "git-upload-pack", want(&commit)),
            post("/alice/open.git", "git-upload-pack", gzipped.into_inner())
                .header("content-encoding", "gzip"),
        ] {
            let reply = request
                .header("content-type", "application/x-git-upload-pack-request")
                .send(&app)
                .await;
            assert_eq!(reply.status, StatusCode::OK);
            assert_eq!(
                reply.header(header::CONTENT_TYPE),
                "application/x-git-upload-pack-result"
            );
            assert!(reply.text().starts_with("0008NAK\n"), "{}", reply.text());
            assert!(
                reply.body.windows(4).any(|w| w == b"PACK"),
                "{}",
                reply.text()
            );
        }
    }

    async fn slots_free_within(app: &TestApp, wait: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + wait;
        while tokio::time::Instant::now() < deadline {
            if app.state.git_slots.available_permits() == 1 {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        false
    }

    async fn one_slot(db: PgPool) -> TestApp {
        TestApp::new(db).await.with(|state| {
            state.git_slots = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
            state.git_stall = std::time::Duration::from_millis(300);
        })
    }

    #[sqlx::test]
    async fn a_request_body_that_stops_arriving_gives_its_git_slot_back(db: PgPool) {
        let app = one_slot(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "open", "public").await;
        app.commit("alice", "open", "main", &[("README.md", b"hi")]);
        let stalled = futures_util::stream::pending::<Result<Vec<u8>, io::Error>>();
        let req = Request::post("/alice/open.git/git-upload-pack")
            .header(
                header::CONTENT_TYPE,
                "application/x-git-upload-pack-request",
            )
            .header(header::CONTENT_LENGTH, "100000")
            .body(Body::from_stream(stalled))
            .unwrap();
        let response = app.response(req).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            slots_free_within(&app, std::time::Duration::from_secs(10)).await,
            "the slot is still held"
        );
        drop(response);
        assert_eq!(
            fetch("/alice/open.git").send(&app).await.status,
            StatusCode::OK
        );
    }

    #[sqlx::test]
    async fn a_client_that_stops_reading_gives_its_git_slot_back(db: PgPool) {
        let app = one_slot(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "open", "public").await;
        let big: Vec<u8> = (0..4 * 1024 * 1024u32)
            .map(|n| u8::try_from(n % 251).unwrap())
            .collect();
        app.commit("alice", "open", "main", &[("big.bin", &big)]);
        let req = Request::get("/api/v1/repos/alice/open/raw?ref=main&path=big.bin")
            .body(Body::empty())
            .unwrap();
        let response = app.response(req).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            slots_free_within(&app, std::time::Duration::from_secs(10)).await,
            "the slot is still held"
        );
        drop(response);
    }
}
