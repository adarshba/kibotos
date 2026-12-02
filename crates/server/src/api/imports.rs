use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::import::{ImportVia, ItemStatus};
use kibotos_db::imports::{self, ImportItem, ImportJob, NewJob, StatusCounts};
use kibotos_import::map::redact;
use kibotos_import::{Client, Invalid, Request, Secret, preflight};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{Json, Page, Path, Query};
use crate::app::AppState;
use crate::auth::Admin;
use crate::error::{AppError, ErrorBody};

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    /// The Bitbucket base URL: https://, or http:// to this machine only
    url: String,
    /// A Bitbucket HTTP access token; kept in memory for this import only
    token: String,
    /// The Bitbucket project key, such as PRJ
    project: String,
    /// One repository slug to import instead of the whole project
    #[serde(default)]
    repo: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImportPage {
    imports: Vec<ImportJob>,
    more: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImportDetail {
    job: ImportJob,
    counts: StatusCounts,
    items: Vec<ImportItem>,
    more: bool,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ItemFilter {
    /// pending, imported, updated, unchanged, skipped or failed; every item when left out
    status: Option<String>,
    #[param(minimum = 1)]
    page: Option<i64>,
}

fn invalid(err: Invalid) -> AppError {
    AppError::invalid(err.field, err.message)
}

#[utoipa::path(
    get,
    path = "/admin/imports",
    operation_id = "list_imports",
    tag = "imports",
    security(("session" = []), ("token" = [])),
    params(Page),
    responses(
        (status = 200, description = "Imports, newest first, 25 a page", body = ImportPage),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not a site admin, or a token without the admin scope", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    _admin: Admin,
    Query(page): Query<Page>,
) -> Result<Json<ImportPage>, AppError> {
    let (imports, more) = imports::list(&state.db, page.number()?).await?;
    Ok(Json(ImportPage { imports, more }))
}

#[utoipa::path(
    post,
    path = "/admin/imports",
    operation_id = "create_import",
    tag = "imports",
    security(("session" = []), ("token" = [])),
    request_body = ImportRequest,
    responses(
        (status = 202, description = "Bitbucket answered the preflight; the import runs in the background", body = ImportJob),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not a site admin, or a token without the admin scope; or csrf_required", body = ErrorBody),
        (status = 409, description = "import_running: this project from this server is importing now", body = ErrorBody),
        (status = 422, description = "invalid url (scheme, user info, query, http off this machine, Bitbucket before 7.0, clone links on another address), token (empty, too long, spaces, rejected with 401), project (format, personal ~ key, unreadable, missing) or repo (missing)", body = ErrorBody),
        (status = 502, description = "bitbucket_unreachable: no usable answer from that URL", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Json(request): Json<ImportRequest>,
) -> Result<(StatusCode, Json<ImportJob>), AppError> {
    let wanted =
        Request::parse(&request.url, &request.project, request.repo.as_deref()).map_err(invalid)?;
    let secret = Secret::parse(&request.token).map_err(invalid)?;
    let client = Client::new(wanted.base.clone(), secret).map_err(AppError::internal)?;
    if let Err(refusal) = preflight(&client, &wanted).await {
        let reason = redact(&refusal.to_string(), &request.token);
        if let Some(field) = refusal.field() {
            tracing::info!(field, %reason, by = admin.id, "import refused by its preflight");
            return Err(AppError::invalid(field, reason));
        }
        tracing::warn!(%reason, by = admin.id, "Bitbucket unreachable for an import");
        return Err(AppError::BitbucketUnreachable);
    }
    let job = imports::create(
        &state.db,
        NewJob {
            base_url: &wanted.base_url(),
            project: &wanted.project,
            repo: wanted.repo.as_deref(),
            via: ImportVia::Api,
            created_by: Some(admin.id),
        },
    )
    .await?;
    tracing::info!(job = job.id, project = %job.project, by = admin.id, "import queued");
    state
        .imports
        .spawn(&state, client, job.id, Some(admin.id), wanted);
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[utoipa::path(
    get,
    path = "/admin/imports/{id}",
    operation_id = "show_import",
    tag = "imports",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Import id"), ItemFilter),
    responses(
        (status = 200, description = "The import, its item counts by status, and its items in the order they were found, 100 a page", body = ImportDetail),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not a site admin, or a token without the admin scope", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid status or page", body = ErrorBody),
    )
)]
pub async fn show(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<i64>,
    Query(filter): Query<ItemFilter>,
) -> Result<Json<ImportDetail>, AppError> {
    let page = Page { page: filter.page }.number()?;
    let status = filter
        .status
        .as_deref()
        .map(str::parse::<ItemStatus>)
        .transpose()
        .map_err(|_| {
            AppError::invalid(
                "status",
                "status must be pending, imported, updated, unchanged, skipped or failed",
            )
        })?;
    let job = imports::find(&state.db, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let counts = imports::tally(&state.db, id).await?;
    let (items, more) = imports::items(&state.db, id, status, page).await?;
    Ok(Json(ImportDetail {
        job,
        counts,
        items,
        more,
    }))
}

#[utoipa::path(
    post,
    path = "/admin/imports/{id}/cancel",
    operation_id = "cancel_import",
    tag = "imports",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Import id")),
    responses(
        (status = 202, description = "Cancel requested; the import stops after its current item", body = ImportJob),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: not a site admin, or a token without the admin scope; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 409, description = "not_running: the import has ended", body = ErrorBody),
    )
)]
pub async fn cancel(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<ImportJob>), AppError> {
    let job = imports::cancel(&state.db, id)
        .await?
        .ok_or(AppError::NotFound)?;
    tracing::info!(job = id, by = admin.id, "import cancel requested");
    Ok((StatusCode::ACCEPTED, Json(job)))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use axum::http::StatusCode;
    use kibotos_import::mock::{Fault, Mock};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::{Reply, TestApp, unknown};

    const TOKEN: &str = "bbt-api-s3cret-42";

    fn body(mock: &Mock) -> Value {
        json!({ "url": mock.url(), "token": TOKEN, "project": "PRJ" })
    }

    async fn admin(app: &TestApp) -> String {
        let root = app.signup("root").await;
        app.make_admin("root").await;
        root
    }

    async fn settled(app: &TestApp, cookie: &str, id: i64) -> Reply {
        let started = Instant::now();
        loop {
            let reply = app
                .get(&format!("/admin/imports/{id}"))
                .cookie(cookie)
                .send()
                .await;
            if reply.json["job"]["status"] != "running" {
                return reply;
            }
            assert!(started.elapsed() < Duration::from_secs(60), "{reply:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn leaks(reply: &Reply) -> bool {
        reply.json.to_string().contains(TOKEN)
    }

    #[sqlx::test]
    async fn an_admin_imports_a_project_and_reads_its_report(db: PgPool) {
        let mock = Mock::start(TOKEN).await.unwrap();
        let app = TestApp::new(db).await;
        let root = admin(&app).await;
        app.signup("alice").await;
        app.signup("bob").await;
        let reply = app
            .post("/admin/imports")
            .cookie(&root)
            .json(body(&mock))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::ACCEPTED, "{reply:?}");
        assert_eq!(
            (
                &reply.json["status"],
                &reply.json["via"],
                &reply.json["created_by"]
            ),
            (&json!("running"), &json!("api"), &json!("root"))
        );
        assert_eq!(reply.json["url"], mock.url());
        assert!(!leaks(&reply));
        let id = reply.json["id"].as_i64().unwrap();

        let done = settled(&app, &root, id).await;
        assert_eq!(done.status, StatusCode::OK);
        assert_eq!(done.json["job"]["status"], "succeeded", "{done:?}");
        assert_eq!(done.json["counts"]["failed"], 0, "{done:?}");
        assert_eq!(done.json["counts"]["pending"], 0);
        assert_eq!(
            done.json["job"]["progress"]["done"],
            done.json["job"]["progress"]["total"]
        );
        assert!(!leaks(&done));
        let items = done.json["items"].as_array().unwrap();
        let reason = |kind: &str, key: &str| {
            items
                .iter()
                .find(|item| item["kind"] == kind && item["key"] == key)
                .map(|item| item["reason"].as_str().unwrap_or_default().to_owned())
                .unwrap()
        };
        assert!(reason("permissions", "PRJ").contains("group developers"));
        assert!(reason("pull", "PRJ/app#3").contains("fork"));

        let skipped = app
            .get(&format!("/admin/imports/{id}?status=skipped"))
            .cookie(&root)
            .send()
            .await;
        assert_eq!(skipped.json["items"].as_array().unwrap().len(), 0);
        let pulls = app
            .get(&format!("/admin/imports/{id}?status=imported&page=1"))
            .cookie(&root)
            .send()
            .await;
        assert!(
            pulls.json["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["status"] == "imported")
        );

        let list = app.get("/admin/imports").cookie(&root).send().await;
        assert_eq!(list.status, StatusCode::OK);
        assert_eq!(list.json["imports"][0]["id"], id);
        assert_eq!(list.json["more"], false);

        let listed = app
            .get("/repos/prj/app/pulls?state=all")
            .cookie(&root)
            .send()
            .await;
        let authors: Vec<(i64, Value, Value)> = listed.json["pulls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pull| {
                (
                    pull["number"].as_i64().unwrap(),
                    pull["author"].clone(),
                    pull["external_author"].clone(),
                )
            })
            .collect();
        assert_eq!(
            authors,
            [
                (3, Value::Null, json!("Jane Citizen")),
                (2, json!("alice"), Value::Null),
                (1, json!("alice"), Value::Null),
            ]
        );
        let activity = app
            .get("/repos/prj/app/pulls/1/activity")
            .cookie(&root)
            .send()
            .await;
        assert_eq!(activity.status, StatusCode::OK, "{activity:?}");
        let first = &activity.json["items"][0];
        assert_eq!(
            (&first["kind"], &first["author"], &first["external_author"]),
            (&json!("comment"), &Value::Null, &json!("Jane Citizen"))
        );
        assert_eq!(first["replies"].as_array().unwrap().len(), 2);
        assert_eq!(first["tasks"][0]["external_author"], Value::Null);
        assert_eq!(first["tasks"][0]["author"], "bob");
        let approved = activity.json["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["kind"] == "event")
            .unwrap();
        assert_eq!(
            (&approved["actor"], &approved["external_actor"]),
            (&json!("bob"), &Value::Null)
        );

        let again = app
            .post(&format!("/admin/imports/{id}/cancel"))
            .cookie(&root)
            .send()
            .await;
        assert_eq!(
            (again.status, again.code()),
            (StatusCode::CONFLICT, "not_running")
        );
    }

    #[sqlx::test]
    async fn the_preflight_names_the_field_and_starts_nothing(db: PgPool) {
        let mock = Mock::start(TOKEN).await.unwrap();
        let app = TestApp::new(db).await;
        let root = admin(&app).await;
        let send = |body: Value| {
            let app = &app;
            let root = root.clone();
            async move {
                app.post("/admin/imports")
                    .cookie(&root)
                    .json(body)
                    .send()
                    .await
            }
        };
        let url = mock.url().to_owned();
        for (body, field) in [
            (
                json!({ "url": "http://bitbucket.example.com", "token": TOKEN, "project": "PRJ" }),
                "url",
            ),
            (
                json!({ "url": "ftp://x", "token": TOKEN, "project": "PRJ" }),
                "url",
            ),
            (
                json!({ "url": "https://u:p@x.example", "token": TOKEN, "project": "PRJ" }),
                "url",
            ),
            (
                json!({ "url": "https://x.example?q=1", "token": TOKEN, "project": "PRJ" }),
                "url",
            ),
            (
                json!({ "url": url, "token": "", "project": "PRJ" }),
                "token",
            ),
            (
                json!({ "url": url, "token": "a b", "project": "PRJ" }),
                "token",
            ),
            (
                json!({ "url": url, "token": "a".repeat(4097), "project": "PRJ" }),
                "token",
            ),
            (
                json!({ "url": url, "token": "wrong", "project": "PRJ" }),
                "token",
            ),
            (
                json!({ "url": url, "token": TOKEN, "project": "~alice" }),
                "project",
            ),
            (
                json!({ "url": url, "token": TOKEN, "project": "P-1" }),
                "project",
            ),
            (
                json!({ "url": url, "token": TOKEN, "project": "NOPE" }),
                "project",
            ),
            (
                json!({ "url": url, "token": TOKEN, "project": "PRJ", "repo": "ghost" }),
                "repo",
            ),
        ] {
            let reply = send(body.clone()).await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
                "{body}"
            );
            assert!(!leaks(&reply));
        }
        let wrong = send(json!({ "url": url, "token": "wrong", "project": "PRJ" })).await;
        assert_eq!(
            wrong.json["error"]["message"],
            "Bitbucket rejected this token (401)"
        );
        mock.fail("/rest/api/1.0/projects/PRJ", &[Fault::Status(403)]);
        let forbidden = send(body(&mock)).await;
        assert_eq!(forbidden.field(), "project");
        mock.edit("/rest/api/1.0/application-properties", |value| {
            value["version"] = json!("6.10.0");
        });
        let old = send(body(&mock)).await;
        assert_eq!(
            (old.field(), old.status),
            ("url", StatusCode::UNPROCESSABLE_ENTITY)
        );
        let gone =
            send(json!({ "url": "http://127.0.0.1:9", "token": TOKEN, "project": "PRJ" })).await;
        assert_eq!(
            (gone.status, gone.code()),
            (StatusCode::BAD_GATEWAY, "bitbucket_unreachable")
        );
        let malformed = send(json!({ "url": url, "project": "PRJ" })).await;
        assert_eq!(
            (malformed.status, malformed.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid")
        );
        let list = app.get("/admin/imports").cookie(&root).send().await;
        assert_eq!(list.json["imports"], json!([]), "no job is listed");
    }

    #[sqlx::test]
    async fn one_import_per_project_runs_at_a_time_and_can_be_canceled(db: PgPool) {
        let mock = Mock::start(TOKEN).await.unwrap();
        let app = TestApp::new(db).await;
        let root = admin(&app).await;
        mock.slow_git(Duration::from_secs(3));
        let first = app
            .post("/admin/imports")
            .cookie(&root)
            .json(body(&mock))
            .send()
            .await;
        assert_eq!(first.status, StatusCode::ACCEPTED);
        let id = first.json["id"].as_i64().unwrap();
        let second = app
            .post("/admin/imports")
            .cookie(&root)
            .json(body(&mock))
            .send()
            .await;
        assert_eq!(
            (second.status, second.code()),
            (StatusCode::CONFLICT, "import_running")
        );
        let canceled = app
            .post(&format!("/admin/imports/{id}/cancel"))
            .cookie(&root)
            .send()
            .await;
        assert_eq!(canceled.status, StatusCode::ACCEPTED, "{canceled:?}");
        assert_eq!(canceled.json["id"], id);
        let done = settled(&app, &root, id).await;
        assert_eq!(done.json["job"]["status"], "canceled", "{done:?}");
        let missing = app
            .post("/admin/imports/999/cancel")
            .cookie(&root)
            .send()
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }

    #[sqlx::test]
    async fn bad_ids_pages_and_statuses_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let root = admin(&app).await;
        for (uri, status, field) in [
            ("/admin/imports/999", StatusCode::NOT_FOUND, ""),
            (
                "/admin/imports?page=0",
                StatusCode::UNPROCESSABLE_ENTITY,
                "page",
            ),
            (
                "/admin/imports/1?status=done",
                StatusCode::UNPROCESSABLE_ENTITY,
                "status",
            ),
            (
                "/admin/imports/1?page=0",
                StatusCode::UNPROCESSABLE_ENTITY,
                "page",
            ),
            ("/admin/imports/x", StatusCode::BAD_REQUEST, ""),
        ] {
            let reply = app.get(uri).cookie(&root).send().await;
            assert_eq!((reply.status, reply.field()), (status, field), "{uri}");
        }
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let root = admin(&app).await;
        let reply = app
            .post("/admin/imports")
            .cookie(&root)
            .json(json!({ "url": "https://x.example", "token": TOKEN, "project_key": "PRJ" }))
            .send()
            .await;
        unknown(&reply, "project_key");
        assert!(!leaks(&reply));
        let list = app.get("/admin/imports").cookie(&root).send().await;
        assert_eq!(list.json["imports"], json!([]), "no job is listed");
    }

    #[sqlx::test]
    async fn only_site_admins_with_an_admin_scope_import(db: PgPool) {
        let app = TestApp::new(db).await;
        let root = admin(&app).await;
        let bob = app.signup("bob").await;
        let plain = app.token(&root, &["repo:write"]).await;
        let scoped = app.token(&root, &["admin"]).await;
        let body = json!({ "url": "https://x.example", "token": TOKEN, "project": "PRJ" });
        for (method, uri) in [
            ("GET", "/admin/imports"),
            ("POST", "/admin/imports"),
            ("GET", "/admin/imports/1"),
            ("POST", "/admin/imports/1/cancel"),
        ] {
            let call = |method: &str| match method {
                "GET" => app.get(uri),
                _ => app.post(uri).json(body.clone()),
            };
            let reply = call(method).send().await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{method} {uri}");
            let reply = call(method).cookie(&bob).send().await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{method} {uri}"
            );
            let reply = call(method).bearer(&plain).send().await;
            assert_eq!(reply.status, StatusCode::FORBIDDEN, "{method} {uri}");
        }
        let reply = app.get("/admin/imports").bearer(&scoped).send().await;
        assert_eq!(reply.status, StatusCode::OK);
        let reply = app
            .post("/admin/imports")
            .cookie(&root)
            .no_csrf()
            .json(body)
            .send()
            .await;
        assert_eq!(reply.code(), "csrf_required");
    }
}
