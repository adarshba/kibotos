use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Action, Matcher};
use kibotos_db::default_reviewers::{self, ConditionPatch, NewCondition, ReviewerCondition};
use kibotos_db::repos;
use serde::Deserialize;
use utoipa::ToSchema;

use super::branch_permissions::matcher;
use super::{Json, Path, users};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};

const MAX_CONDITIONS: i64 = 50;
const MAX_REVIEWERS: usize = 20;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewerConditionRequest {
    /// Branches the pull request comes from
    source: Matcher,
    /// Branches the pull request goes into
    target: Matcher,
    /// Usernames who can read the repository, 1 to 20
    reviewers: Vec<String>,
    /// How many of these reviewers must approve, at most their number; the author never counts
    #[schema(minimum = 0, maximum = 20)]
    required_approvals: u32,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewerConditionUpdateRequest {
    #[serde(default)]
    source: Option<Matcher>,
    #[serde(default)]
    target: Option<Matcher>,
    /// Replaces the reviewers
    #[serde(default)]
    reviewers: Option<Vec<String>>,
    #[serde(default)]
    #[schema(minimum = 0, maximum = 20)]
    required_approvals: Option<u32>,
}

fn side(field: &'static str, value: Option<&Matcher>) -> Result<Option<Matcher>, AppError> {
    value
        .map(|value| matcher(field, value.kind(), value.value()))
        .transpose()
}

fn required(value: u32, reviewers: usize) -> Result<u8, AppError> {
    u8::try_from(value)
        .ok()
        .filter(|value| usize::from(*value) <= reviewers)
        .ok_or_else(|| {
            AppError::invalid(
                "required_approvals",
                format!("required_approvals must be at most the {reviewers} reviewers"),
            )
        })
}

async fn reviewer_ids(
    conn: &mut sqlx::PgConnection,
    repo_id: i64,
    names: &[String],
    held: &[String],
) -> Result<Vec<i64>, AppError> {
    if names.is_empty() {
        return Err(AppError::invalid(
            "reviewers",
            "a condition needs at least one reviewer",
        ));
    }
    Ok(
        users(conn, repo_id, "reviewers", names, held, MAX_REVIEWERS)
            .await?
            .into_iter()
            .map(|reader| reader.id)
            .collect(),
    )
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/default-reviewers",
    operation_id = "list_default_reviewers",
    tag = "default-reviewers",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "Default reviewer conditions, oldest first, with every configured reviewer; only those who can still read the repository are added to pull requests", body = Vec<ReviewerCondition>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<Vec<ReviewerCondition>>, AppError> {
    let access = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage).await?;
    let mut conn = state.db.acquire().await?;
    Ok(Json(
        default_reviewers::list(&mut conn, access.repo.id).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/repos/{owner}/{name}/default-reviewers",
    operation_id = "create_default_reviewers",
    tag = "default-reviewers",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    request_body = ReviewerConditionRequest,
    responses(
        (status = 201, description = "Condition added; new and retargeted pull requests from source into target get its reviewers, and merging waits for required_approvals of them", body = ReviewerCondition),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
        (status = 422, description = "invalid source or target (the repository has 50 conditions), reviewers (empty, unknown, cannot read, over 20) or required_approvals (over the reviewers)", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name)): Path<(String, String)>,
    Json(request): Json<ReviewerConditionRequest>,
) -> Result<(StatusCode, Json<ReviewerCondition>), AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let source = matcher("source", request.source.kind(), request.source.value())?;
    let target = matcher("target", request.target.kind(), request.target.value())?;
    let mut tx = state.db.begin().await?;
    repos::lock(&mut tx, repo.id).await?;
    let reviewers = reviewer_ids(&mut tx, repo.id, &request.reviewers, &[]).await?;
    let required = required(request.required_approvals, reviewers.len())?;
    if default_reviewers::count(&mut tx, repo.id).await? >= MAX_CONDITIONS {
        return Err(AppError::invalid(
            "source",
            format!("a repository takes at most {MAX_CONDITIONS} default reviewer conditions"),
        ));
    }
    let made = default_reviewers::create(
        &mut tx,
        repo.id,
        NewCondition {
            source: &source,
            target: &target,
            reviewers: &reviewers,
            required,
        },
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        condition = made.id,
        by = auth.user.id,
        "default reviewers added"
    );
    Ok((StatusCode::CREATED, Json(made)))
}

#[utoipa::path(
    patch,
    path = "/repos/{owner}/{name}/default-reviewers/{id}",
    operation_id = "update_default_reviewers",
    tag = "default-reviewers",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Condition id"),
    ),
    request_body = ReviewerConditionUpdateRequest,
    responses(
        (status = 200, description = "Updated condition; open pull requests are checked against it at once", body = ReviewerCondition),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the condition", body = ErrorBody),
        (status = 422, description = "invalid source, target, reviewers or required_approvals", body = ErrorBody),
    )
)]
pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
    Json(request): Json<ReviewerConditionUpdateRequest>,
) -> Result<Json<ReviewerCondition>, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let source = side("source", request.source.as_ref())?;
    let target = side("target", request.target.as_ref())?;
    let mut tx = state.db.begin().await?;
    repos::lock(&mut tx, repo.id).await?;
    let current = default_reviewers::get(&mut tx, repo.id, id)
        .await?
        .ok_or(AppError::NotFound)?;
    let reviewers = match &request.reviewers {
        Some(names) => Some(reviewer_ids(&mut tx, repo.id, names, &current.reviewers).await?),
        None => None,
    };
    let count = reviewers.as_ref().map_or(current.reviewers.len(), Vec::len);
    let required = required(
        request
            .required_approvals
            .unwrap_or(current.required_approvals.into()),
        count,
    )?;
    let changed = default_reviewers::update(
        &mut tx,
        repo.id,
        id,
        ConditionPatch {
            source: source.as_ref(),
            target: target.as_ref(),
            reviewers: reviewers.as_deref(),
            required: Some(required),
        },
    )
    .await?
    .ok_or(AppError::NotFound)?;
    tx.commit().await?;
    tracing::info!(
        repo = repo.id,
        condition = id,
        by = auth.user.id,
        "default reviewers updated"
    );
    Ok(Json(changed))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/default-reviewers/{id}",
    operation_id = "delete_default_reviewers",
    tag = "default-reviewers",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("id" = i64, Path, description = "Condition id"),
    ),
    responses(
        (status = 204, description = "Condition removed; reviewers it added stay on their pull requests"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below maintainer, or the token lacks repo:write; or csrf_required", body = ErrorBody),
        (status = 404, description = "not_found: the repository or the condition", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, id)): Path<(String, String, i64)>,
) -> Result<StatusCode, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Manage)
        .await?
        .repo;
    let mut conn = state.db.acquire().await?;
    if !default_reviewers::delete(&mut conn, repo.id, id).await? {
        return Err(AppError::NotFound);
    }
    tracing::info!(
        repo = repo.id,
        condition = id,
        by = auth.user.id,
        "default reviewers removed"
    );
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::pulls::tests::{PULLS, Team, events, open, show, team};
    use super::super::testing::{Reply, unknown};

    const CONDITIONS: &str = "/repos/alice/kibotos/default-reviewers";

    fn refused(reply: &Reply, status: StatusCode, code: &str) {
        assert_eq!((reply.status, reply.code()), (status, code), "{reply:?}");
    }

    fn invalid(reply: &Reply, field: &str) {
        refused(reply, StatusCode::UNPROCESSABLE_ENTITY, "invalid");
        assert_eq!(reply.field(), field, "{reply:?}");
    }

    async fn add(team: &Team, body: Value) -> Reply {
        team.app
            .post(CONDITIONS)
            .cookie(&team.alice)
            .json(body)
            .send()
            .await
    }

    async fn added(team: &Team, body: Value) -> Value {
        let reply = add(team, body).await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        reply.json
    }

    fn into_main(reviewers: &[&str], required: u32) -> Value {
        json!({
            "source": { "kind": "any" },
            "target": { "kind": "branch", "value": "main" },
            "reviewers": reviewers,
            "required_approvals": required,
        })
    }

    fn reviewers(pull: &Value) -> Vec<&str> {
        pull["reviewers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reviewer| reviewer["username"].as_str().unwrap())
            .collect()
    }

    async fn approve(team: &Team, cookie: &str, number: i64) {
        let reply = team
            .app
            .put(&format!("{PULLS}/{number}/review"))
            .cookie(cookie)
            .json(json!({ "state": "approved" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }

    fn quota(pull: &Value) -> Value {
        pull["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["kind"] == "default_reviewers")
            .cloned()
            .unwrap_or(Value::Null)
    }

    #[sqlx::test]
    async fn an_admin_adds_edits_and_removes_conditions(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let made = added(&team, into_main(&["carol", "bob", "carol"], 2)).await;
        assert_eq!(
            (
                &made["source"],
                &made["target"],
                &made["reviewers"],
                &made["required_approvals"]
            ),
            (
                &json!({ "kind": "any" }),
                &json!({ "kind": "branch", "value": "main" }),
                &json!(["bob", "carol"]),
                &json!(2)
            )
        );
        let listed = app.get(CONDITIONS).cookie(&team.alice).send().await;
        assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
        assert_eq!(listed.json, json!([made.clone()]));

        let url = format!("{CONDITIONS}/{}", made["id"]);
        let patch = |body: Value| app.patch(&url).cookie(&team.alice).json(body).send();
        let changed = patch(json!({ "source": { "kind": "pattern", "value": "feature/*" }, "required_approvals": 1 })).await;
        assert_eq!(changed.status, StatusCode::OK, "{changed:?}");
        assert_eq!(
            (
                &changed.json["source"],
                &changed.json["reviewers"],
                &changed.json["required_approvals"]
            ),
            (
                &json!({ "kind": "pattern", "value": "feature/*" }),
                &json!(["bob", "carol"]),
                &json!(1)
            )
        );
        invalid(
            &patch(json!({ "reviewers": ["bob"], "required_approvals": 2 })).await,
            "required_approvals",
        );
        let fewer = patch(json!({ "reviewers": ["bob"] })).await;
        assert_eq!(
            (&fewer.json["reviewers"], &fewer.json["required_approvals"]),
            (&json!(["bob"]), &json!(1))
        );
        invalid(
            &patch(json!({ "required_approvals": 2 })).await,
            "required_approvals",
        );
        invalid(&patch(json!({ "reviewers": [] })).await, "reviewers");
        invalid(
            &patch(json!({ "target": { "kind": "branch", "value": "a b" } })).await,
            "target",
        );

        let gone = app.delete(&url).cookie(&team.alice).send().await;
        assert_eq!(gone.status, StatusCode::NO_CONTENT, "{gone:?}");
        refused(
            &app.delete(&url).cookie(&team.alice).send().await,
            StatusCode::NOT_FOUND,
            "not_found",
        );
        refused(&patch(json!({})).await, StatusCode::NOT_FOUND, "not_found");
    }

    #[sqlx::test]
    async fn conditions_are_refused_with_the_field_at_fault(db: PgPool) {
        let team = team(db, "private").await;
        let body = |source: Value, target: Value, reviewers: Value, required: u32| json!({ "source": source, "target": target, "reviewers": reviewers, "required_approvals": required });
        let any = json!({ "kind": "any" });
        let cases = [
            (
                body(
                    json!({ "kind": "pattern", "value": "" }),
                    any.clone(),
                    json!(["bob"]),
                    0,
                ),
                "source",
            ),
            (
                body(
                    any.clone(),
                    json!({ "kind": "branch", "value": "a..b" }),
                    json!(["bob"]),
                    0,
                ),
                "target",
            ),
            (body(any.clone(), any.clone(), json!([]), 0), "reviewers"),
            (
                body(any.clone(), any.clone(), json!(["dave"]), 0),
                "reviewers",
            ),
            (
                body(any.clone(), any.clone(), json!(["nobody"]), 0),
                "reviewers",
            ),
            (
                body(
                    any.clone(),
                    any.clone(),
                    json!((0..21).map(|n| format!("u{n}")).collect::<Vec<_>>()),
                    0,
                ),
                "reviewers",
            ),
            (
                body(any.clone(), any.clone(), json!(["bob", "carol"]), 3),
                "required_approvals",
            ),
            (
                body(any.clone(), any.clone(), json!(["bob"]), 300),
                "required_approvals",
            ),
        ];
        for (request, field) in cases {
            invalid(&add(&team, request).await, field);
        }
        invalid(
            &add(&team, json!({ "source": any, "target": { "kind": "glob" }, "reviewers": ["bob"], "required_approvals": 0 })).await,
            "target.kind",
        );
        sqlx::query(
            "insert into default_reviewers (repo_id) select r.id from repos r, generate_series(1, 50) \
             where r.name = 'kibotos'",
        )
        .execute(&team.app.state.db)
        .await
        .unwrap();
        invalid(&add(&team, into_main(&["bob"], 0)).await, "source");
    }

    #[sqlx::test]
    async fn only_maintainers_with_a_write_token_see_or_change_conditions(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let made = added(&team, into_main(&["bob"], 1)).await;
        let one = format!("{CONDITIONS}/{}", made["id"]);
        let read_token = app.token(&team.alice, &["repo:read"]).await;
        let write_token = app.token(&team.alice, &["repo:write"]).await;
        let routes = [
            ("GET", CONDITIONS.to_owned(), Value::Null),
            ("POST", CONDITIONS.to_owned(), into_main(&["carol"], 0)),
            ("PATCH", one.clone(), json!({})),
            ("DELETE", one.clone(), Value::Null),
        ];
        for (method, url, body) in routes {
            let call = |who: Option<(&str, bool)>| {
                let mut call = match method {
                    "GET" => app.get(&url),
                    "POST" => app.post(&url),
                    "PATCH" => app.patch(&url),
                    _ => app.delete(&url),
                };
                if !body.is_null() {
                    call = call.json(body.clone());
                }
                match who {
                    Some((token, true)) => call.bearer(token).no_csrf(),
                    Some((cookie, false)) => call.cookie(cookie),
                    None => call,
                }
            };
            refused(
                &call(None).send().await,
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
            );
            refused(
                &call(Some((team.dave.as_str(), false))).send().await,
                StatusCode::NOT_FOUND,
                "not_found",
            );
            refused(
                &call(Some((team.bob.as_str(), false))).send().await,
                StatusCode::FORBIDDEN,
                "forbidden",
            );
            refused(
                &call(Some((read_token.as_str(), true))).send().await,
                StatusCode::FORBIDDEN,
                "forbidden",
            );
            let ok = call(Some((write_token.as_str(), true))).send().await;
            assert!(ok.status.is_success(), "{method} {url}: {ok:?}");
        }
    }

    #[sqlx::test]
    async fn new_pull_requests_get_default_reviewers_and_wait_for_their_approvals(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.make_admin("dave").await;
        added(&team, into_main(&["alice", "bob", "carol"], 2)).await;
        added(
            &team,
            json!({
                "source": { "kind": "pattern", "value": "fix/*" },
                "target": { "kind": "any" },
                "reviewers": ["dave"],
                "required_approvals": 1,
            }),
        )
        .await;
        let pull = open(
            app,
            &team.alice,
            json!({ "title": "Spell three", "source": "feature", "target": "main", "reviewers": ["dave"] }),
        )
        .await;
        assert_eq!(
            reviewers(&pull),
            ["bob", "carol", "dave"],
            "never the author"
        );
        assert_eq!(
            quota(&pull),
            json!({ "kind": "default_reviewers", "passed": false, "have": 0, "need": 2, "reviewers": ["bob", "carol"], "pipeline": null, "status": null })
        );
        let number = pull["number"].as_i64().unwrap();
        let merge = || {
            app.post(&format!("{PULLS}/{number}/merge"))
                .cookie(&team.alice)
                .json(json!({ "strategy": "merge", "head": pull["head_sha"] }))
                .send()
        };
        approve(&team, &team.bob, number).await;
        assert_eq!(quota(&show(app, &team.alice, number).await)["have"], 1);
        let blocked = merge().await;
        refused(&blocked, StatusCode::CONFLICT, "checks_failed");
        assert!(
            blocked.json["error"]["message"]
                .as_str()
                .unwrap()
                .contains("1 of 2 default reviewers approved"),
            "{blocked:?}"
        );
        approve(&team, &team.carol, number).await;
        assert_eq!(quota(&show(app, &team.alice, number).await)["passed"], true);
        let merged = merge().await;
        assert_eq!(merged.status, StatusCode::OK, "{merged:?}");
    }

    #[sqlx::test]
    async fn retargeting_adds_the_new_targets_default_reviewers(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "next", "main");
        added(
            &team,
            json!({
                "source": { "kind": "any" },
                "target": { "kind": "branch", "value": "next" },
                "reviewers": ["bob", "carol"],
                "required_approvals": 1,
            }),
        )
        .await;
        let pull = open(
            app,
            &team.bob,
            json!({ "title": "Spell three", "source": "feature", "target": "main", "reviewers": ["carol"] }),
        )
        .await;
        assert_eq!(reviewers(&pull), ["carol"]);
        assert_eq!(quota(&pull), Value::Null, "no condition covers main");
        let number = pull["number"].as_i64().unwrap();
        let reply = app
            .patch(&format!("{PULLS}/{number}"))
            .cookie(&team.bob)
            .json(json!({ "target": "next" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(
            reviewers(&reply.json),
            ["carol"],
            "the author bob is never added"
        );
        assert_eq!(
            quota(&reply.json),
            json!({ "kind": "default_reviewers", "passed": false, "have": 0, "need": 1, "reviewers": ["carol"], "pipeline": null, "status": null })
        );
        assert_eq!(
            events(app, &team.bob, number).await,
            [json!({ "kind": "retargeted", "from": "main", "to": "next" })]
        );

        app.branch("alice", "kibotos", "other", "feature");
        let pull = open(
            app,
            &team.alice,
            json!({ "title": "Other", "source": "other", "target": "main" }),
        )
        .await;
        let number = pull["number"].as_i64().unwrap();
        let reply = app
            .patch(&format!("{PULLS}/{number}"))
            .cookie(&team.alice)
            .json(json!({ "target": "next" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let shown = show(app, &team.alice, number).await;
        assert_eq!(reviewers(&shown), ["bob", "carol"]);
        assert_eq!(
            events(app, &team.alice, number).await,
            [
                json!({ "kind": "retargeted", "from": "main", "to": "next" }),
                json!({ "kind": "reviewer_added", "user": "bob" }),
                json!({ "kind": "reviewer_added", "user": "carol" }),
            ]
        );
    }

    #[sqlx::test]
    async fn pull_requests_retargeted_by_a_source_deletion_get_default_reviewers(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "stacked", "feature");
        app.commit("alice", "kibotos", "stacked", &[("more.txt", b"more\n")]);
        let first = open(
            app,
            &team.alice,
            json!({ "title": "Spell three", "source": "feature", "target": "main" }),
        )
        .await;
        let second = open(
            app,
            &team.bob,
            json!({ "title": "More", "source": "stacked", "target": "feature" }),
        )
        .await;
        added(&team, into_main(&["alice", "bob", "carol"], 1)).await;
        approve(&team, &team.bob, first["number"].as_i64().unwrap()).await;
        let reply = app
            .post(&format!("{PULLS}/{}/merge", first["number"]))
            .cookie(&team.alice)
            .json(json!({ "strategy": "merge", "head": first["head_sha"], "delete_source": true }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["note"], Value::Null);
        let number = second["number"].as_i64().unwrap();
        let stacked = show(app, &team.bob, number).await;
        assert_eq!(stacked["target"], "main");
        assert_eq!(reviewers(&stacked), ["alice", "carol"]);
        let added: Vec<Value> = events(app, &team.bob, number)
            .await
            .into_iter()
            .filter(|event| event["kind"] == "reviewer_added")
            .collect();
        assert_eq!(
            added,
            [
                json!({ "kind": "reviewer_added", "user": "alice" }),
                json!({ "kind": "reviewer_added", "user": "carol" }),
            ]
        );
    }

    #[sqlx::test]
    async fn default_reviewers_past_the_reviewer_cap_leave_the_pull_request_editable(db: PgPool) {
        let team = team(db, "public").await;
        let app = &team.app;
        let names: Vec<String> = (0..25).map(|n| format!("u{n:02}")).collect();
        for name in &names {
            app.signup(name).await;
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        added(&team, into_main(&names[..20], 0)).await;
        added(&team, into_main(&names[20..], 0)).await;
        let pull = open(
            app,
            &team.alice,
            json!({ "title": "Spell three", "source": "feature", "target": "main" }),
        )
        .await;
        assert_eq!(reviewers(&pull), names);
        let url = format!("{PULLS}/{}", pull["number"]);
        let patch = |reviewers: &[&str]| {
            app.patch(&url)
                .cookie(&team.alice)
                .json(json!({ "reviewers": reviewers }))
                .send()
        };
        let same = patch(&names).await;
        assert_eq!(same.status, StatusCode::OK, "{same:?}");
        let fewer = patch(&names[1..]).await;
        assert_eq!(fewer.status, StatusCode::OK, "{fewer:?}");
        assert_eq!(reviewers(&fewer.json), &names[1..]);
        let more = [&names[1..], &["dave"]].concat();
        invalid(&patch(&more).await, "reviewers");
    }

    #[sqlx::test]
    async fn people_who_lost_read_access_stay_until_an_admin_drops_them(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let made = added(&team, into_main(&["bob", "carol"], 1)).await;
        let pull = open(
            app,
            &team.alice,
            json!({ "title": "Spell three", "source": "feature", "target": "main" }),
        )
        .await;
        let gone = app
            .delete("/repos/alice/kibotos/collaborators/carol")
            .cookie(&team.alice)
            .send()
            .await;
        assert_eq!(gone.status, StatusCode::NO_CONTENT, "{gone:?}");

        let listed = app.get(CONDITIONS).cookie(&team.alice).send().await;
        assert_eq!(listed.json[0]["reviewers"], json!(["bob", "carol"]));
        let url = format!("{CONDITIONS}/{}", made["id"]);
        let patch = |body: Value| app.patch(&url).cookie(&team.alice).json(body).send();
        let kept = patch(json!({ "reviewers": ["bob", "carol"], "required_approvals": 2 })).await;
        assert_eq!(kept.status, StatusCode::OK, "{kept:?}");
        assert_eq!(kept.json["reviewers"], json!(["bob", "carol"]));
        let dropped = patch(json!({ "reviewers": ["bob"], "required_approvals": 1 })).await;
        assert_eq!(dropped.json["reviewers"], json!(["bob"]), "{dropped:?}");
        invalid(
            &patch(json!({ "reviewers": ["bob", "carol"] })).await,
            "reviewers",
        );

        let url = format!("{PULLS}/{}", pull["number"]);
        let patch = |reviewers: &[&str]| {
            app.patch(&url)
                .cookie(&team.alice)
                .json(json!({ "reviewers": reviewers }))
                .send()
        };
        assert_eq!(reviewers(&pull), ["bob", "carol"]);
        let kept = patch(&["bob", "carol"]).await;
        assert_eq!(kept.status, StatusCode::OK, "{kept:?}");
        let dropped = patch(&["bob"]).await;
        assert_eq!(reviewers(&dropped.json), ["bob"], "{dropped:?}");
        invalid(&patch(&["bob", "carol"]).await, "reviewers");
    }

    #[sqlx::test]
    async fn concurrent_edits_of_one_condition_never_require_more_than_its_reviewers(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let made = added(&team, into_main(&["bob", "carol"], 1)).await;
        let url = format!("{CONDITIONS}/{}", made["id"]);
        let patch = |body: Value| app.patch(&url).cookie(&team.alice).json(body).send();
        let mut hold = app.state.db.begin().await.unwrap();
        sqlx::query("select id from default_reviewers where id = $1 for update")
            .bind(made["id"].as_i64().unwrap())
            .execute(&mut *hold)
            .await
            .unwrap();
        let release = async {
            loop {
                let (waiting,): (i64,) = sqlx::query_as(
                    "select count(*) from pg_stat_activity \
                     where datname = current_database() and wait_event_type = 'Lock'",
                )
                .fetch_one(&app.state.db)
                .await
                .unwrap();
                if waiting == 2 {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            hold.rollback().await.unwrap();
        };
        let (fewer, stricter, ()) = tokio::join!(
            patch(json!({ "reviewers": ["bob"] })),
            patch(json!({ "required_approvals": 2 })),
            release,
        );
        let mut statuses = [fewer.status, stricter.status];
        statuses.sort();
        assert_eq!(
            statuses,
            [StatusCode::OK, StatusCode::UNPROCESSABLE_ENTITY],
            "{fewer:?} {stricter:?}"
        );
        let stored = &app.get(CONDITIONS).cookie(&team.alice).send().await.json[0];
        assert!(
            stored["required_approvals"].as_u64().unwrap()
                <= stored["reviewers"].as_array().unwrap().len() as u64,
            "{stored}"
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        for (call, body, field) in [
            (
                app.post("/repos/alice/kibotos/default-reviewers"),
                json!({ "source": { "kind": "any" }, "target": { "kind": "any" }, "reviewers": ["bob"], "required_approvals": 1, "approvals": 1 }),
                "approvals",
            ),
            (
                app.patch("/repos/alice/kibotos/default-reviewers/1"),
                json!({ "users": ["bob"] }),
                "users",
            ),
        ] {
            unknown(&call.cookie(&team.alice).json(body).send().await, field);
        }
    }
}
