mod account;
mod branch_permissions;
mod default_reviewers;
mod deploy_keys;
mod files;
mod history;
mod images;
mod imports;
mod issues;
mod keys;
mod labels;
mod orgs;
mod pipelines;
mod pulls;
mod repos;
mod reviews;
mod runner;
mod runners;
mod search;
mod tokens;
mod webhooks;

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt;
use std::str::FromStr;

use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use kibotos_db::repos::Reader;
use serde::de::{DeserializeOwned, Deserializer, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::openapi::security::{ApiKey, ApiKeyValue, HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::openapi::{ContentBuilder, OpenApi, Ref, RefOr, ResponseBuilder};
use utoipa::{IntoParams, OpenApi as _};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub use self::account::{SignupRequest, create_user};
pub use self::runners::create_runner;
use crate::app::AppState;
use crate::error::AppError;
use crate::{auth, git_http};

#[derive(utoipa::OpenApi)]
#[openapi(info(title = "kibotos", description = "Self-hosted git forge"))]
struct ApiDoc;

pub struct Json<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Json<T> {
    type Rejection = AppError;

    async fn from_request(request: Request, state: &S) -> Result<Self, AppError> {
        let axum::Json(Object(body)) =
            axum::Json::<Object<T>>::from_request(request, state).await?;
        Ok(Json(body))
    }
}

// Derived struct visitors also accept JSON arrays, by field position.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(MapOnly(deserializer)).map(Object)
    }
}

struct MapOnly<D>(D);

impl<'de, D: Deserializer<'de>> Deserializer<'de> for MapOnly<D> {
    type Error = D::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_any(visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.0.deserialize_map(ObjectVisitor(visitor))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier
        ignored_any
    }
}

struct ObjectVisitor<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for ObjectVisitor<V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<V::Value, A::Error> {
        self.0.visit_map(map)
    }
}

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(AppError))]
pub struct Path<T>(pub T);

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(AppError))]
pub struct Query<T>(pub T);

impl From<JsonRejection> for AppError {
    fn from(rejection: JsonRejection) -> Self {
        let data = match &rejection {
            JsonRejection::JsonDataError(data) => data,
            JsonRejection::MissingJsonContentType(_) => {
                return AppError::UnsupportedMedia("Content-Type must be application/json");
            }
            _ if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                return AppError::PayloadTooLarge;
            }
            _ => return AppError::BadRequest(rejection.body_text()),
        };
        let Some(err) = data.source().and_then(Error::source).and_then(|source| {
            source.downcast_ref::<serde_path_to_error::Error<serde_json::Error>>()
        }) else {
            return AppError::BadRequest(rejection.body_text());
        };
        let path = err.path();
        let inner = err.inner();
        let message = inner.to_string();
        let position = format!(" at line {} column {}", inner.line(), inner.column());
        AppError::Unprocessable {
            field: path.iter().next().map(|_| path.to_string()),
            message: message
                .strip_suffix(&position)
                .unwrap_or(&message)
                .to_owned(),
        }
    }
}

impl From<PathRejection> for AppError {
    fn from(rejection: PathRejection) -> Self {
        AppError::BadRequest(rejection.body_text())
    }
}

impl From<QueryRejection> for AppError {
    fn from(rejection: QueryRejection) -> Self {
        AppError::BadRequest(rejection.body_text())
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Page {
    #[param(minimum = 1)]
    page: Option<i64>,
}

impl Page {
    fn number(&self) -> Result<i64, AppError> {
        match self.page {
            None => Ok(1),
            Some(page) if page >= 1 => Ok(page),
            Some(_) => Err(AppError::invalid("page", "page must be 1 or more")),
        }
    }
}

fn check_len(field: &'static str, value: &str, max: usize) -> Result<(), AppError> {
    if value.contains('\0') {
        return Err(AppError::invalid(
            field,
            format!("{field} must not contain NUL characters"),
        ));
    }
    if value.chars().count() > max {
        return Err(AppError::invalid(
            field,
            format!("{field} must be at most {max} characters"),
        ));
    }
    Ok(())
}

fn check_required(field: &'static str, value: &str, max: usize) -> Result<(), AppError> {
    if value.trim().is_empty() {
        return Err(AppError::invalid(field, format!("{field} is required")));
    }
    check_len(field, value, max)
}

const MAX_USERNAME: usize = 63;

async fn users(
    conn: &mut PgConnection,
    repo_id: i64,
    field: &'static str,
    names: &[String],
    held: &[String],
    max: usize,
) -> Result<Vec<Reader>, AppError> {
    for name in names {
        check_len(field, name, MAX_USERNAME)?;
    }
    let (kept, added): (Vec<String>, Vec<String>) = names
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .partition(|name| held.contains(name));
    if !added.is_empty() && kept.len() + added.len() > max {
        return Err(AppError::invalid(
            field,
            format!("{field} takes at most {max} users"),
        ));
    }
    let mut users = kibotos_db::repos::readers(&mut *conn, repo_id, &added).await?;
    if let Some(missing) = added
        .iter()
        .find(|name| !users.iter().any(|user| &user.username == *name))
    {
        return Err(AppError::invalid(
            field,
            format!("{missing} is not a user who can read this repository"),
        ));
    }
    users.extend(kibotos_db::repos::named(conn, &kept).await?);
    Ok(users)
}

fn state_filter<T: FromStr>(value: Option<&str>, open: T) -> Result<Option<T>, AppError> {
    match value {
        None => Ok(Some(open)),
        Some("all") => Ok(None),
        Some(text) => text
            .parse()
            .map(Some)
            .map_err(|_| AppError::invalid("state", "state must be open, closed or all")),
    }
}

fn check_email(value: &str) -> Result<(), AppError> {
    let valid = value.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !value.chars().any(char::is_whitespace)
    });
    if !valid {
        return Err(AppError::invalid("email", "email must look like name@host"));
    }
    check_len("email", value, 254)
}

fn check_password(field: &'static str, value: &str) -> Result<(), AppError> {
    let len = value.chars().count();
    if !(10..=1024).contains(&len) {
        return Err(AppError::invalid(
            field,
            "password must be 10 to 1024 characters",
        ));
    }
    Ok(())
}

pub fn routes() -> (Router<AppState>, OpenApi) {
    let v1 = OpenApiRouter::new()
        .routes(routes!(account::meta))
        .routes(routes!(account::signup))
        .routes(routes!(account::login))
        .routes(routes!(account::logout))
        .routes(routes!(account::me, account::update_me))
        .routes(routes!(account::change_password))
        .routes(routes!(account::end_sessions))
        .routes(routes!(tokens::list, tokens::create))
        .routes(routes!(tokens::delete))
        .routes(routes!(keys::list, keys::create))
        .routes(routes!(keys::delete))
        .routes(routes!(repos::mine))
        .routes(routes!(repos::list, repos::create))
        .routes(routes!(repos::show, repos::update, repos::delete))
        .routes(routes!(repos::members))
        .routes(routes!(repos::collaborators))
        .routes(routes!(repos::set_collaborator, repos::remove_collaborator))
        .routes(routes!(account::profile))
        .routes(routes!(issues::list, issues::create))
        .routes(routes!(issues::show, issues::update))
        .routes(routes!(issues::timeline))
        .routes(routes!(issues::comment))
        .routes(routes!(issues::edit_comment, issues::delete_comment))
        .routes(routes!(issues::markdown))
        .routes(routes!(labels::list, labels::create))
        .routes(routes!(labels::update, labels::delete))
        .routes(routes!(labels::milestones, labels::create_milestone))
        .routes(routes!(labels::update_milestone, labels::delete_milestone))
        .routes(routes!(files::refs))
        .routes(routes!(files::contents))
        .routes(routes!(files::raw))
        .routes(routes!(history::commits))
        .routes(routes!(history::commit))
        .routes(routes!(history::branches))
        .routes(routes!(history::delete_branch))
        .routes(routes!(history::tags))
        .routes(routes!(
            branch_permissions::list,
            branch_permissions::create
        ))
        .routes(routes!(
            branch_permissions::update,
            branch_permissions::delete
        ))
        .routes(routes!(branch_permissions::reorder))
        .routes(routes!(branch_permissions::preview))
        .routes(routes!(default_reviewers::list, default_reviewers::create))
        .routes(routes!(
            default_reviewers::update,
            default_reviewers::delete
        ))
        .routes(routes!(pulls::compare))
        .routes(routes!(pulls::list, pulls::create))
        .routes(routes!(pulls::show, pulls::update))
        .routes(routes!(pulls::diff))
        .routes(routes!(pulls::commits))
        .routes(routes!(pulls::merge))
        .routes(routes!(pulls::decline))
        .routes(routes!(pulls::reopen))
        .routes(routes!(reviews::activity))
        .routes(routes!(reviews::comment))
        .routes(routes!(reviews::edit_comment, reviews::delete_comment))
        .routes(routes!(reviews::create_task))
        .routes(routes!(reviews::update_task, reviews::delete_task))
        .routes(routes!(reviews::review))
        .routes(routes!(pipelines::list, pipelines::create))
        .routes(routes!(pipelines::show))
        .routes(routes!(pipelines::cancel))
        .routes(routes!(pipelines::retry))
        .routes(routes!(pipelines::job))
        .routes(routes!(pipelines::log))
        .routes(routes!(pipelines::stream))
        .routes(routes!(runners::list, runners::create))
        .routes(routes!(runners::delete))
        .routes(routes!(runner::claim))
        .routes(routes!(runner::heartbeat))
        .routes(routes!(runner::log))
        .routes(routes!(runner::finish))
        .routes(routes!(runner::source))
        .merge(platform())
        .layer(middleware::from_fn(auth::csrf));
    let (router, mut spec) = OpenApiRouter::with_openapi(ApiDoc::openapi())
        .nest("/api/v1", v1)
        .merge(git_http::routes())
        .split_for_parts();
    finish(&mut spec);
    (router, spec)
}

fn platform() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(repos::transfer))
        .routes(routes!(orgs::owner))
        .routes(routes!(orgs::create))
        .routes(routes!(orgs::update))
        .routes(routes!(orgs::mine))
        .routes(routes!(orgs::members))
        .routes(routes!(orgs::set_member, orgs::remove_member))
        .routes(routes!(orgs::teams, orgs::create_team))
        .routes(routes!(
            orgs::show_team,
            orgs::update_team,
            orgs::delete_team
        ))
        .routes(routes!(orgs::add_team_member, orgs::remove_team_member))
        .routes(routes!(orgs::grant, orgs::revoke))
        .routes(routes!(webhooks::list, webhooks::create))
        .routes(routes!(webhooks::update, webhooks::delete))
        .routes(routes!(webhooks::test))
        .routes(routes!(webhooks::deliveries))
        .routes(routes!(webhooks::delivery))
        .routes(routes!(webhooks::redeliver))
        .routes(routes!(deploy_keys::list, deploy_keys::create))
        .routes(routes!(deploy_keys::delete))
        .routes(routes!(search::search))
        .routes(routes!(images::image))
        .routes(routes!(imports::list, imports::create))
        .routes(routes!(imports::show))
        .routes(routes!(imports::cancel))
}

pub fn openapi() -> OpenApi {
    routes().1
}

fn finish(spec: &mut OpenApi) {
    let components = spec.components.get_or_insert_default();
    components.add_security_scheme(
        "session",
        SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new(auth::COOKIE))),
    );
    components.add_security_scheme(
        "token",
        SecurityScheme::Http(
            HttpBuilder::new()
                .scheme(HttpAuthScheme::Bearer)
                .bearer_format("kbt_")
                .build(),
        ),
    );
    components.add_security_scheme(
        "runner",
        SecurityScheme::Http(
            HttpBuilder::new()
                .scheme(HttpAuthScheme::Bearer)
                .bearer_format("kbr_")
                .build(),
        ),
    );
    components.add_security_scheme(
        "basic",
        SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Basic).build()),
    );
    let error = |description: &str| {
        ResponseBuilder::new()
            .description(description)
            .content(
                "application/json",
                ContentBuilder::new()
                    .schema(Some(Ref::from_schema_name("ErrorBody")))
                    .build(),
            )
            .build()
    };
    let api = spec
        .paths
        .paths
        .iter_mut()
        .filter(|(path, _)| path.starts_with("/api/"));
    for (_, item) in api {
        let operations = [
            (&mut item.get, false),
            (&mut item.post, true),
            (&mut item.put, true),
            (&mut item.patch, true),
            (&mut item.delete, true),
        ];
        for (operation, mutation) in operations {
            let Some(operation) = operation else {
                continue;
            };
            let responses = &mut operation.responses.responses;
            let mut add = |status: &str, description: &str| {
                responses
                    .entry(status.to_owned())
                    .or_insert_with(|| error(description).into());
            };
            add("400", "bad_request: malformed JSON, path or query");
            add("500", "internal");
            if matches!(&operation.request_body, Some(RefOr::T(body)) if body.content.contains_key("application/json"))
            {
                add("413", "payload_too_large: the body is over 2 MiB");
                add(
                    "415",
                    "unsupported_media_type: Content-Type must be application/json",
                );
            }
            if mutation {
                add(
                    "403",
                    "csrf_required: send X-Kibotos-Csrf: 1 or a bearer token",
                );
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::net::SocketAddr;

    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::extract::connect_info::MockConnectInfo;
    use axum::http::{HeaderMap, Method, Request, StatusCode, header};
    use kibotos_git::Store;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use tempfile::TempDir;
    use tower::ServiceExt;

    use crate::app::{AppState, Signup, router};
    use crate::auth::{COOKIE, CSRF_HEADER};
    use crate::hook::HookEnv;

    pub const PASSWORD: &str = "correct horse battery";

    pub struct TestApp {
        pub state: AppState,
        router: Router,
        pub dir: TempDir,
    }

    pub struct Call<'a> {
        app: &'a TestApp,
        method: Method,
        uri: String,
        body: Option<Value>,
        raw: Option<&'static str>,
        cookie: Option<String>,
        bearer: Option<String>,
        csrf: bool,
        headers: Vec<(&'static str, String)>,
    }

    #[derive(Debug)]
    pub struct Reply {
        pub status: StatusCode,
        pub headers: HeaderMap,
        pub json: Value,
    }

    impl Reply {
        pub fn code(&self) -> &str {
            self.json["error"]["code"].as_str().unwrap_or_default()
        }

        pub fn field(&self) -> &str {
            self.json["error"]["field"].as_str().unwrap_or_default()
        }

        pub fn message(&self) -> &str {
            self.json["error"]["message"].as_str().unwrap_or_default()
        }

        pub fn cookie(&self) -> Option<String> {
            self.headers
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|value| value.to_str().ok())
                .find_map(|value| value.strip_prefix(&format!("{COOKIE}=")))
                .map(|rest| rest.split(';').next().unwrap_or_default().to_owned())
        }

        pub fn set_cookie(&self) -> String {
            self.headers[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .to_owned()
        }
    }

    impl TestApp {
        pub async fn new(db: PgPool) -> Self {
            Self::build(db, Signup::Open, false).await
        }

        pub fn with(self, change: impl FnOnce(&mut AppState)) -> Self {
            let mut state = self.state;
            change(&mut state);
            let router = router(state.clone())
                .layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4000))));
            Self {
                state,
                router,
                dir: self.dir,
            }
        }

        pub async fn with_signup(db: PgPool, signup: Signup) -> Self {
            Self::build(db, signup, false).await
        }

        pub async fn build(db: PgPool, signup: Signup, secure_cookies: bool) -> Self {
            let _ = tracing_subscriber::fmt().with_test_writer().try_init();
            kibotos_db::migrate(&db).await.unwrap();
            let dir = tempfile::tempdir().unwrap();
            let repos = Store::open(dir.path()).await.unwrap();
            let state = AppState::new(db, repos, signup, secure_cookies, HookEnv::default(), 2222);
            let router = router(state.clone())
                .layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4000))));
            Self { state, router, dir }
        }

        pub fn call(&self, method: Method, uri: &str) -> Call<'_> {
            Call {
                app: self,
                method,
                uri: format!("/api/v1{uri}"),
                body: None,
                raw: None,
                cookie: None,
                bearer: None,
                csrf: true,
                headers: Vec::new(),
            }
        }

        pub fn get(&self, uri: &str) -> Call<'_> {
            self.call(Method::GET, uri)
        }

        pub fn post(&self, uri: &str) -> Call<'_> {
            self.call(Method::POST, uri)
        }

        pub fn patch(&self, uri: &str) -> Call<'_> {
            self.call(Method::PATCH, uri)
        }

        pub fn put(&self, uri: &str) -> Call<'_> {
            self.call(Method::PUT, uri)
        }

        pub fn delete(&self, uri: &str) -> Call<'_> {
            self.call(Method::DELETE, uri)
        }

        pub async fn signup(&self, username: &str) -> String {
            let reply = self
                .post("/auth/signup")
                .json(json!({
                    "username": username,
                    "email": format!("{username}@example.com"),
                    "password": PASSWORD,
                }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
            reply.cookie().unwrap()
        }

        pub async fn make_admin(&self, username: &str) {
            sqlx::query(
                "update users set is_admin = true \
                 where id = (select id from owners where name = $1)",
            )
            .bind(username)
            .execute(&self.state.db)
            .await
            .unwrap();
        }

        pub async fn token(&self, cookie: &str, scopes: &[&str]) -> String {
            let reply = self
                .post("/user/tokens")
                .cookie(cookie)
                .json(json!({ "name": format!("t-{}", crate::auth::secret()), "scopes": scopes }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
            reply.json["secret"].as_str().unwrap().to_owned()
        }

        pub async fn runner(&self, name: &str) -> String {
            let token = crate::auth::runner_token();
            kibotos_db::runners::create(&self.state.db, name, &crate::auth::digest(&token), None)
                .await
                .unwrap();
            token
        }

        pub async fn repo(&self, cookie: &str, name: &str, visibility: &str) -> Value {
            let reply = self
                .post("/repos")
                .cookie(cookie)
                .json(json!({ "name": name, "visibility": visibility }))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
            reply.json
        }

        pub async fn response(&self, req: Request<Body>) -> axum::response::Response {
            self.router.clone().oneshot(req).await.unwrap()
        }

        pub async fn request(&self, req: Request<Body>) -> Raw {
            let res = self.router.clone().oneshot(req).await.unwrap();
            let status = res.status();
            let headers = res.headers().clone();
            let body = to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec();
            Raw {
                status,
                headers,
                body,
            }
        }

        pub fn git(&self, owner: &str, name: &str) -> git2::Repository {
            let path = self.dir.path().join(format!("repos/{owner}/{name}.git"));
            git2::Repository::open_bare(path).unwrap()
        }

        pub fn branch(&self, owner: &str, name: &str, branch: &str, from: &str) -> String {
            let repo = self.git(owner, name);
            let tip = repo
                .find_reference(&format!("refs/heads/{from}"))
                .unwrap()
                .target()
                .unwrap();
            repo.reference(&format!("refs/heads/{branch}"), tip, true, "test")
                .unwrap();
            tip.to_string()
        }

        pub fn commit(
            &self,
            owner: &str,
            name: &str,
            branch: &str,
            files: &[(&str, &[u8])],
        ) -> String {
            let repo = self.git(owner, name);
            let parent = repo
                .find_reference(&format!("refs/heads/{branch}"))
                .and_then(|tip| tip.peel_to_commit())
                .ok();
            let base = match &parent {
                Some(parent) => parent.tree().unwrap(),
                None => repo
                    .find_tree(repo.treebuilder(None).unwrap().write().unwrap())
                    .unwrap(),
            };
            let mut update = git2::build::TreeUpdateBuilder::new();
            for (file, bytes) in files {
                update.upsert(*file, repo.blob(bytes).unwrap(), git2::FileMode::Blob);
            }
            let tree = repo
                .find_tree(update.create_updated(&repo, &base).unwrap())
                .unwrap();
            let who = git2::Signature::now("A", "a@example.com").unwrap();
            repo.commit(
                Some(&format!("refs/heads/{branch}")),
                &who,
                &who,
                "x",
                &tree,
                &parent.iter().collect::<Vec<_>>(),
            )
            .unwrap()
            .to_string()
        }
    }

    #[track_caller]
    pub fn unknown(reply: &Reply, field: &str) {
        assert_eq!(
            (reply.status, reply.code(), reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
            "{reply:?}"
        );
        let name = field.rsplit('.').next().unwrap_or(field);
        assert!(
            reply
                .message()
                .starts_with(&format!("unknown field `{name}`")),
            "{reply:?}"
        );
    }

    #[derive(Debug)]
    pub struct Raw {
        pub status: StatusCode,
        pub headers: HeaderMap,
        pub body: Vec<u8>,
    }

    impl Raw {
        pub fn header(&self, name: impl header::AsHeaderName) -> &str {
            self.headers
                .get(name)
                .map_or("", |value| value.to_str().unwrap())
        }

        pub fn text(&self) -> String {
            String::from_utf8_lossy(&self.body).into_owned()
        }
    }

    impl Call<'_> {
        pub fn json(mut self, body: Value) -> Self {
            self.body = Some(body);
            self
        }

        pub fn raw(mut self, body: &'static str) -> Self {
            self.raw = Some(body);
            self
        }

        pub fn cookie(mut self, cookie: &str) -> Self {
            self.cookie = Some(cookie.to_owned());
            self
        }

        pub fn bearer(mut self, token: &str) -> Self {
            self.bearer = Some(token.to_owned());
            self
        }

        pub fn no_csrf(mut self) -> Self {
            self.csrf = false;
            self
        }

        pub fn header(mut self, name: &'static str, value: &str) -> Self {
            self.headers.push((name, value.to_owned()));
            self
        }

        pub async fn send(self) -> Reply {
            let mut req = Request::builder().method(self.method).uri(self.uri);
            if self.csrf {
                req = req.header(CSRF_HEADER, "1");
            }
            if let Some(cookie) = self.cookie {
                req = req.header(header::COOKIE, format!("{COOKIE}={cookie}"));
            }
            if let Some(token) = self.bearer {
                req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            for (name, value) in self.headers {
                req = req.header(name, value);
            }
            let body = match (self.body, self.raw) {
                (Some(json), _) => {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                    Body::from(json.to_string())
                }
                (None, Some(raw)) => {
                    req = req.header(header::CONTENT_TYPE, "application/json");
                    Body::from(raw)
                }
                (None, None) => Body::empty(),
            };
            let res = self
                .app
                .router
                .clone()
                .oneshot(req.body(body).unwrap())
                .await
                .unwrap();
            let status = res.status();
            let headers = res.headers().clone();
            let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
            let json = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap_or_else(|err| {
                    panic!("{status}: {err}: {}", String::from_utf8_lossy(&bytes))
                })
            };
            Reply {
                status,
                headers,
                json,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use serde_json::json;
    use sqlx::PgPool;

    use super::testing::TestApp;
    use super::*;
    use crate::auth::CSRF_HEADER;

    #[test]
    fn web_openapi_json_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/openapi.json");
        let text =
            std::fs::read_to_string(path).expect("web/openapi.json is missing; run `make api`");
        let committed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(
            committed == serde_json::to_value(openapi()).unwrap(),
            "web/openapi.json is stale; run `make api`"
        );
    }

    #[test]
    fn operation_ids_are_unique() {
        let spec = serde_json::to_value(openapi()).unwrap();
        let mut ids: Vec<&str> = spec["paths"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|item| item.as_object().unwrap().values())
            .map(|operation| operation["operationId"].as_str().unwrap())
            .collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count, "duplicate operationId in {ids:?}");
    }

    const ROUTES: &[&str] = &[
        "DELETE /api/v1/admin/runners/{id}",
        "DELETE /api/v1/orgs/{org}/members/{username}",
        "DELETE /api/v1/orgs/{org}/teams/{team}",
        "DELETE /api/v1/orgs/{org}/teams/{team}/members/{username}",
        "DELETE /api/v1/orgs/{org}/teams/{team}/repos/{repo}",
        "DELETE /api/v1/repos/{owner}/{name}",
        "DELETE /api/v1/repos/{owner}/{name}/branch-permissions/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/branches/{branch}",
        "DELETE /api/v1/repos/{owner}/{name}/collaborators/{username}",
        "DELETE /api/v1/repos/{owner}/{name}/default-reviewers/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/hooks/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/issues/{number}/comments/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/keys/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/labels/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/milestones/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/pulls/{number}/comments/{id}",
        "DELETE /api/v1/repos/{owner}/{name}/pulls/{number}/tasks/{id}",
        "DELETE /api/v1/user/keys/{id}",
        "DELETE /api/v1/user/sessions",
        "DELETE /api/v1/user/tokens/{id}",
        "GET /api/v1/admin/imports",
        "GET /api/v1/admin/imports/{id}",
        "GET /api/v1/admin/runners",
        "GET /api/v1/image",
        "GET /api/v1/meta",
        "GET /api/v1/orgs/{org}/members",
        "GET /api/v1/orgs/{org}/teams",
        "GET /api/v1/orgs/{org}/teams/{team}",
        "GET /api/v1/owners/{name}",
        "GET /api/v1/repos",
        "GET /api/v1/repos/{owner}/{name}",
        "GET /api/v1/repos/{owner}/{name}/branch-permissions",
        "GET /api/v1/repos/{owner}/{name}/branch-permissions/preview",
        "GET /api/v1/repos/{owner}/{name}/branches",
        "GET /api/v1/repos/{owner}/{name}/collaborators",
        "GET /api/v1/repos/{owner}/{name}/commits",
        "GET /api/v1/repos/{owner}/{name}/commits/{sha}",
        "GET /api/v1/repos/{owner}/{name}/compare",
        "GET /api/v1/repos/{owner}/{name}/contents",
        "GET /api/v1/repos/{owner}/{name}/default-reviewers",
        "GET /api/v1/repos/{owner}/{name}/hooks",
        "GET /api/v1/repos/{owner}/{name}/hooks/{id}/deliveries",
        "GET /api/v1/repos/{owner}/{name}/hooks/{id}/deliveries/{delivery}",
        "GET /api/v1/repos/{owner}/{name}/issues",
        "GET /api/v1/repos/{owner}/{name}/issues/{number}",
        "GET /api/v1/repos/{owner}/{name}/issues/{number}/timeline",
        "GET /api/v1/repos/{owner}/{name}/jobs/{id}",
        "GET /api/v1/repos/{owner}/{name}/jobs/{id}/log",
        "GET /api/v1/repos/{owner}/{name}/jobs/{id}/log/stream",
        "GET /api/v1/repos/{owner}/{name}/keys",
        "GET /api/v1/repos/{owner}/{name}/labels",
        "GET /api/v1/repos/{owner}/{name}/members",
        "GET /api/v1/repos/{owner}/{name}/milestones",
        "GET /api/v1/repos/{owner}/{name}/pipelines",
        "GET /api/v1/repos/{owner}/{name}/pipelines/{id}",
        "GET /api/v1/repos/{owner}/{name}/pulls",
        "GET /api/v1/repos/{owner}/{name}/pulls/{number}",
        "GET /api/v1/repos/{owner}/{name}/pulls/{number}/activity",
        "GET /api/v1/repos/{owner}/{name}/pulls/{number}/commits",
        "GET /api/v1/repos/{owner}/{name}/pulls/{number}/diff",
        "GET /api/v1/repos/{owner}/{name}/raw",
        "GET /api/v1/repos/{owner}/{name}/refs",
        "GET /api/v1/repos/{owner}/{name}/tags",
        "GET /api/v1/runner/jobs/{id}/source",
        "GET /api/v1/search",
        "GET /api/v1/user",
        "GET /api/v1/user/keys",
        "GET /api/v1/user/orgs",
        "GET /api/v1/user/repos",
        "GET /api/v1/user/tokens",
        "GET /api/v1/users/{username}",
        "GET /{owner}/{repo}/info/refs",
        "PATCH /api/v1/orgs/{org}",
        "PATCH /api/v1/orgs/{org}/teams/{team}",
        "PATCH /api/v1/repos/{owner}/{name}",
        "PATCH /api/v1/repos/{owner}/{name}/branch-permissions/{id}",
        "PATCH /api/v1/repos/{owner}/{name}/default-reviewers/{id}",
        "PATCH /api/v1/repos/{owner}/{name}/hooks/{id}",
        "PATCH /api/v1/repos/{owner}/{name}/issues/{number}",
        "PATCH /api/v1/repos/{owner}/{name}/issues/{number}/comments/{id}",
        "PATCH /api/v1/repos/{owner}/{name}/labels/{id}",
        "PATCH /api/v1/repos/{owner}/{name}/milestones/{id}",
        "PATCH /api/v1/repos/{owner}/{name}/pulls/{number}",
        "PATCH /api/v1/repos/{owner}/{name}/pulls/{number}/comments/{id}",
        "PATCH /api/v1/repos/{owner}/{name}/pulls/{number}/tasks/{id}",
        "PATCH /api/v1/user",
        "POST /api/v1/admin/imports",
        "POST /api/v1/admin/imports/{id}/cancel",
        "POST /api/v1/admin/runners",
        "POST /api/v1/auth/login",
        "POST /api/v1/auth/logout",
        "POST /api/v1/auth/signup",
        "POST /api/v1/orgs",
        "POST /api/v1/orgs/{org}/teams",
        "POST /api/v1/repos",
        "POST /api/v1/repos/{owner}/{name}/branch-permissions",
        "POST /api/v1/repos/{owner}/{name}/default-reviewers",
        "POST /api/v1/repos/{owner}/{name}/hooks",
        "POST /api/v1/repos/{owner}/{name}/hooks/{id}/deliveries/{delivery}/redeliver",
        "POST /api/v1/repos/{owner}/{name}/hooks/{id}/test",
        "POST /api/v1/repos/{owner}/{name}/issues",
        "POST /api/v1/repos/{owner}/{name}/issues/{number}/comments",
        "POST /api/v1/repos/{owner}/{name}/keys",
        "POST /api/v1/repos/{owner}/{name}/labels",
        "POST /api/v1/repos/{owner}/{name}/markdown",
        "POST /api/v1/repos/{owner}/{name}/milestones",
        "POST /api/v1/repos/{owner}/{name}/pipelines",
        "POST /api/v1/repos/{owner}/{name}/pipelines/{id}/cancel",
        "POST /api/v1/repos/{owner}/{name}/pipelines/{id}/retry",
        "POST /api/v1/repos/{owner}/{name}/pulls",
        "POST /api/v1/repos/{owner}/{name}/pulls/{number}/comments",
        "POST /api/v1/repos/{owner}/{name}/pulls/{number}/comments/{id}/tasks",
        "POST /api/v1/repos/{owner}/{name}/pulls/{number}/decline",
        "POST /api/v1/repos/{owner}/{name}/pulls/{number}/merge",
        "POST /api/v1/repos/{owner}/{name}/pulls/{number}/reopen",
        "POST /api/v1/repos/{owner}/{name}/transfer",
        "POST /api/v1/runner/claim",
        "POST /api/v1/runner/jobs/{id}/finish",
        "POST /api/v1/runner/jobs/{id}/heartbeat",
        "POST /api/v1/runner/jobs/{id}/log",
        "POST /api/v1/user/keys",
        "POST /api/v1/user/tokens",
        "POST /{owner}/{repo}/git-receive-pack",
        "POST /{owner}/{repo}/git-upload-pack",
        "PUT /api/v1/orgs/{org}/members/{username}",
        "PUT /api/v1/orgs/{org}/teams/{team}/members/{username}",
        "PUT /api/v1/orgs/{org}/teams/{team}/repos/{repo}",
        "PUT /api/v1/repos/{owner}/{name}/branch-permissions/order",
        "PUT /api/v1/repos/{owner}/{name}/collaborators/{username}",
        "PUT /api/v1/repos/{owner}/{name}/pulls/{number}/review",
        "PUT /api/v1/user/password",
    ];

    #[test]
    fn spec_lists_every_route_with_its_errors() {
        let spec = serde_json::to_value(openapi()).unwrap();
        let paths = spec["paths"].as_object().unwrap();
        let mut routes: Vec<String> = paths
            .iter()
            .flat_map(|(path, item)| {
                item.as_object()
                    .unwrap()
                    .keys()
                    .map(move |method| format!("{} {path}", method.to_uppercase()))
            })
            .collect();
        routes.sort();
        assert_eq!(routes, ROUTES);
        let login = &spec["paths"]["/api/v1/auth/login"]["post"]["responses"];
        for status in ["200", "400", "401", "403", "429", "500"] {
            assert!(login[status].is_object(), "login {status}");
        }
        assert!(spec["components"]["securitySchemes"]["session"].is_object());
        assert!(spec["components"]["schemas"]["ErrorBody"].is_object());
    }

    #[sqlx::test]
    async fn mutations_need_the_csrf_header_unless_bearer(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app
            .post("/repos")
            .cookie(&cookie)
            .no_csrf()
            .json(json!({ "name": "kibotos" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::FORBIDDEN, "csrf_required")
        );

        let reply = app
            .post("/auth/login")
            .no_csrf()
            .json(json!({ "login": "alice", "password": testing::PASSWORD }))
            .send()
            .await;
        assert_eq!(reply.code(), "csrf_required", "login CSRF");

        let token = app.token(&cookie, &["repo:write"]).await;
        let reply = app
            .post("/repos")
            .bearer(&token)
            .no_csrf()
            .json(json!({ "name": "kibotos" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);

        let reply = app.get("/user").cookie(&cookie).no_csrf().send().await;
        assert_eq!(reply.status, StatusCode::OK, "GET needs no header");
    }

    #[sqlx::test]
    async fn csrf_header_must_be_1(db: PgPool) {
        let app = TestApp::new(db).await;
        let reply = app.post("/auth/logout").no_csrf().send().await;
        assert_eq!(reply.code(), "csrf_required");
    }

    #[sqlx::test]
    async fn malformed_json_is_bad_request(db: PgPool) {
        let app = TestApp::new(db).await;
        for raw in ["{", r#"{"login": "a", "password": "b"} {}"#, ""] {
            let reply = app.post("/auth/login").raw(raw).send().await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::BAD_REQUEST, "bad_request"),
                "{raw}"
            );
        }
    }

    #[sqlx::test]
    async fn json_bodies_without_the_type_or_over_the_limit_say_so(db: PgPool) {
        let app = TestApp::new(db).await;
        let send = |content_type: Option<&str>, body: String| {
            let mut req = Request::post("/api/v1/auth/login").header(CSRF_HEADER, "1");
            if let Some(content_type) = content_type {
                req = req.header(header::CONTENT_TYPE, content_type);
            }
            app.request(req.body(Body::from(body)).unwrap())
        };
        let login = r#"{"login": "a", "password": "b"}"#.to_owned();
        for content_type in [None, Some("text/plain")] {
            let reply = send(content_type, login.clone()).await;
            assert_eq!(
                reply.status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{content_type:?}"
            );
            assert!(
                reply.text().contains(r#""code":"unsupported_media_type""#),
                "{}",
                reply.text()
            );
        }
        let huge = format!(
            r#"{{"login": "a", "password": "{}"}}"#,
            "x".repeat(3_000_000)
        );
        let reply = send(Some("application/json"), huge).await;
        assert_eq!(reply.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(
            reply.text().contains(r#""code":"payload_too_large""#),
            "{}",
            reply.text()
        );
        let spec = openapi();
        let login = spec.paths.paths["/api/v1/auth/login"]
            .post
            .as_ref()
            .unwrap();
        for status in ["413", "415"] {
            assert!(login.responses.responses.contains_key(status), "{status}");
        }
    }

    #[sqlx::test]
    async fn json_of_the_wrong_shape_names_the_field(db: PgPool) {
        let app = TestApp::new(db).await;
        for (raw, field, message) in [
            (
                r#"{"login": 1, "password": "x"}"#,
                Some("login"),
                "invalid type: integer `1`, expected a string",
            ),
            (
                r#"{"login": "a", "pasword": "x"}"#,
                Some("pasword"),
                "unknown field `pasword`, expected `login` or `password`",
            ),
            (r#"{"login": "a"}"#, None, "missing field `password`"),
            ("[]", None, "invalid type: sequence, expected a JSON object"),
            (
                r#"["a", "x"]"#,
                None,
                "invalid type: sequence, expected a JSON object",
            ),
            (
                r#""a""#,
                None,
                r#"invalid type: string "a", expected a JSON object"#,
            ),
            ("null", None, "invalid type: null, expected a JSON object"),
        ] {
            let reply = app.post("/auth/login").raw(raw).send().await;
            assert_eq!(
                (reply.status, reply.code(), reply.message()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", message),
                "{raw}"
            );
            assert_eq!(reply.json["error"]["field"].as_str(), field, "{raw}");
        }
    }

    #[sqlx::test]
    async fn bad_path_and_query_are_bad_request(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app.delete("/user/tokens/abc").cookie(&cookie).send().await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::BAD_REQUEST, "bad_request")
        );
        let reply = app.get("/repos?page=x").send().await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::BAD_REQUEST, "bad_request")
        );
        let reply = app.get("/repos?page=0").send().await;
        assert_eq!(
            (reply.status, reply.code(), reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid", "page")
        );
    }

    #[test]
    fn email_check_mirrors_the_schema() {
        for ok in ["a@b", "alice@example.com", "a.b+c@d.e"] {
            assert!(check_email(ok).is_ok(), "{ok}");
        }
        for bad in ["", "a", "@b", "a@", "a@b@c", "a b@c", "a@b c", "a@b\n"] {
            assert!(check_email(bad).is_err(), "{bad:?}");
        }
    }
}
