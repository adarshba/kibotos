use axum::extract::State;
use axum::http::StatusCode;
use kibotos_core::{Action, Change, Restriction, Rule, applicable, refuse};
use kibotos_db::branch_permissions;
use kibotos_db::pipelines::{self, Badge};
use kibotos_git::{Branch, CommitSummary, LineKind, Sha, Status, Tag};
use serde::Serialize;
use utoipa::ToSchema;

use super::files::{Location, locate};
use super::pipelines::writer;
use super::{Json, Page, Path, Query};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};
use crate::hook::{self, RefUpdate};
use crate::render;

#[derive(Debug, Serialize, ToSchema)]
pub struct ListedCommit {
    #[serde(flatten)]
    commit: CommitSummary,
    /// The newest pipeline on each ref at this commit, combined
    #[schema(required = true)]
    pipeline: Option<Badge>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CommitPage {
    commits: Vec<ListedCommit>,
    more: bool,
    /// Whether the path exists at the ref; always true without a path
    exists: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ListedBranch {
    #[serde(flatten)]
    branch: Branch,
    /// Branch permission kinds on this branch for anyone not exempt, without who is exempt
    restrictions: Vec<Restriction>,
    /// The newest pipeline on each ref at the branch's commit, combined
    #[schema(required = true)]
    pipeline: Option<Badge>,
    /// Whether you may delete it: you can push, it is not the default branch, and no branch
    /// permission you are not exempt from forbids it
    can_delete: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BranchPage {
    branches: Vec<ListedBranch>,
    more: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TagPage {
    tags: Vec<Tag>,
    more: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CommitDetail {
    #[serde(flatten)]
    commit: CommitSummary,
    body: String,
    diff: Diff,
    /// The newest pipeline on each ref at this commit, combined
    #[schema(required = true)]
    pipeline: Option<Badge>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Diff {
    files: Vec<FileDiff>,
    changed: usize,
    additions: usize,
    deletions: usize,
    truncated: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FileDiff {
    status: Status,
    path: String,
    #[schema(required = true)]
    old_path: Option<String>,
    additions: usize,
    deletions: usize,
    patch: Patch,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Patch {
    Text { hunks: Vec<Hunk> },
    Binary,
    Large,
    Omitted,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Hunk {
    old_start: u32,
    old_lines: u32,
    new_start: u32,
    new_lines: u32,
    header: String,
    lines: Vec<DiffLine>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DiffLine {
    kind: LineKind,
    #[schema(required = true)]
    old: Option<u32>,
    #[schema(required = true)]
    new: Option<u32>,
    html: String,
}

async fn badges(
    state: &AppState,
    repo_id: i64,
    shas: Vec<String>,
) -> Result<std::collections::HashMap<String, Badge>, AppError> {
    let mut conn = state.db.acquire().await?;
    Ok(pipelines::at_commits(&mut conn, repo_id, &shas).await?)
}

pub(super) fn number(page: &Page) -> Result<usize, AppError> {
    Ok(usize::try_from(page.number()?).unwrap_or(usize::MAX))
}

pub(super) fn present(diff: kibotos_git::Diff) -> Diff {
    let files: Vec<FileDiff> = diff
        .files
        .into_iter()
        .map(|file| {
            let kibotos_git::FileDiff {
                status,
                path,
                old_path,
                additions,
                deletions,
                patch,
            } = file;
            let patch = match patch {
                kibotos_git::Patch::Text(hunks) => Patch::Text {
                    hunks: hunks
                        .into_iter()
                        .map(|hunk| highlight(old_path.as_deref().unwrap_or(&path), &path, hunk))
                        .collect(),
                },
                kibotos_git::Patch::Binary => Patch::Binary,
                kibotos_git::Patch::Large => Patch::Large,
                kibotos_git::Patch::Omitted => Patch::Omitted,
            };
            FileDiff {
                status,
                path,
                old_path,
                additions,
                deletions,
                patch,
            }
        })
        .collect();
    Diff {
        additions: files.iter().map(|file| file.additions).sum(),
        deletions: files.iter().map(|file| file.deletions).sum(),
        files,
        changed: diff.changed,
        truncated: diff.truncated,
    }
}

// The work runs in its own task holding the slot: spawn_blocking cannot be
// cancelled, so a client that hangs up must not free the slot while git2 runs.
pub(super) async fn detached<T: Send + 'static>(
    state: &AppState,
    work: impl Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    let slot = state
        .history_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(AppError::internal)?;
    tokio::spawn(async move {
        let _slot = slot;
        work.await
    })
    .await?
}

fn highlight(old_path: &str, path: &str, hunk: kibotos_git::Hunk) -> Hunk {
    let side = |path, skip| {
        let texts: Vec<&str> = hunk
            .lines
            .iter()
            .filter(|line| line.kind != skip)
            .map(|line| line.text.as_str())
            .collect();
        render::lines(path, &texts).into_iter()
    };
    let (mut old, mut new) = (
        side(old_path, LineKind::Added),
        side(path, LineKind::Removed),
    );
    let lines = hunk
        .lines
        .iter()
        .map(|line| DiffLine {
            kind: line.kind,
            old: line.old,
            new: line.new,
            html: match line.kind {
                LineKind::Removed => old.next(),
                LineKind::Added => new.next(),
                LineKind::Context => {
                    old.next();
                    new.next()
                }
            }
            .unwrap_or_default(),
        })
        .collect();
    Hunk {
        old_start: hunk.old_start,
        old_lines: hunk.old_lines,
        new_start: hunk.new_start,
        new_lines: hunk.new_lines,
        header: hunk.header,
        lines,
    }
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/commits",
    tag = "history",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        Location,
        Page,
    ),
    responses(
        (status = 200, description = "Commits reachable from the ref, children before parents and otherwise newest first, 50 per page. With a path, only commits whose entry there differs from every parent's; renames are not followed", body = CommitPage),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "unknown_ref: no branch, tag or commit by that name, or the default branch has no commits yet; not_found: the repository does not exist", body = ErrorBody),
        (status = 422, description = "invalid ref, path or page", body = ErrorBody),
    )
)]
pub async fn commits(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(location): Query<Location>,
    Query(page): Query<Page>,
) -> Result<Json<CommitPage>, AppError> {
    let repo = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read)
        .await?
        .repo;
    let (rev, path) = locate(&repo, &location)?;
    let page = number(&page)?;
    let (repos, repo_id) = (state.repos.clone(), repo.id);
    let log = detached(&state, async move {
        Ok(repos
            .log(&repo.owner, &repo.name, &rev, &path, page)
            .await?)
    })
    .await?;
    let shas = log.commits.items.iter().map(|c| c.sha.clone()).collect();
    let mut found = badges(&state, repo_id, shas).await?;
    Ok(Json(CommitPage {
        commits: log
            .commits
            .items
            .into_iter()
            .map(|commit| ListedCommit {
                pipeline: found.remove(&commit.sha),
                commit,
            })
            .collect(),
        more: log.commits.more,
        exists: log.exists,
    }))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/commits/{sha}",
    tag = "history",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("sha" = String, Path, description = "Commit id or a unique prefix of at least 7 hex characters"),
    ),
    responses(
        (status = 200, description = "The commit with its unified diff against the first parent (the empty tree for a root), renames detected. At most 300 files are listed; a side over 1 MiB is large, and once 10,000 lines are shown further files are omitted with their counts", body = CommitDetail),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found: the repository does not exist, or no single commit matches", body = ErrorBody),
        (status = 422, description = "invalid sha", body = ErrorBody),
    )
)]
pub async fn commit(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name, sha)): Path<(String, String, String)>,
) -> Result<Json<CommitDetail>, AppError> {
    let repo = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read)
        .await?
        .repo;
    let sha = Sha::parse(&sha)
        .ok_or_else(|| AppError::invalid("sha", "sha must be 7 to 64 hex characters"))?;
    let (repos, repo_id) = (state.repos.clone(), repo.id);
    let mut detail = detached(&state, async move {
        let commit = repos.commit(&repo.owner, &repo.name, &sha).await?;
        Ok(tokio::task::spawn_blocking(move || CommitDetail {
            commit: commit.summary,
            body: commit.body,
            diff: present(commit.diff),
            pipeline: None,
        })
        .await?)
    })
    .await?;
    detail.pipeline = badges(&state, repo_id, vec![detail.commit.sha.clone()])
        .await?
        .remove(&detail.commit.sha);
    Ok(Json(detail))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/branches",
    tag = "history",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        Page,
    ),
    responses(
        (status = 200, description = "Branches, the default first, then by newest commit and name, 50 per page, each with its commits ahead of and behind the default branch (null for the default itself or when it does not exist) and the branch permission kinds on it", body = BranchPage),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found, also for a private repository you cannot read", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn branches(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(page): Query<Page>,
) -> Result<Json<BranchPage>, AppError> {
    let access = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read).await?;
    let page = number(&page)?;
    let mut conn = state.db.acquire().await?;
    let rules = branch_permissions::rules(&mut conn, access.repo.id, None).await?;
    let pusher = match auth.as_ref().filter(|_| writer(auth.as_ref(), &access)) {
        Some(auth) => {
            Some(branch_permissions::rules(&mut conn, access.repo.id, Some(auth.user.id)).await?)
        }
        None => None,
    };
    drop(conn);
    let repo = access.repo;
    let (repos, repo_id, default) = (state.repos.clone(), repo.id, repo.default_branch.clone());
    let listing = detached(&state, async move {
        Ok(repos.branches(&repo.owner, &repo.name, page).await?)
    })
    .await?;
    let shas = listing.items.iter().map(|b| b.commit.sha.clone()).collect();
    let found = badges(&state, repo_id, shas).await?;
    let branches = listing
        .items
        .into_iter()
        .map(|branch| ListedBranch {
            restrictions: applicable(&rules, &format!("refs/heads/{}", branch.name)),
            pipeline: found.get(&branch.commit.sha).copied(),
            can_delete: !branch.default
                && branch.name != default
                && pusher
                    .as_ref()
                    .is_some_and(|rules| undeletable(rules, &branch.name).is_none()),
            branch,
        })
        .collect();
    Ok(Json(BranchPage {
        branches,
        more: listing.more,
    }))
}

fn undeletable(rules: &[Rule], branch: &str) -> Option<String> {
    let refname = format!("refs/heads/{branch}");
    refuse(&applicable(rules, &refname), Change::Delete)
        .map(|kind| hook::refusal(rules, &refname, kind))
}

#[utoipa::path(
    delete,
    path = "/repos/{owner}/{name}/branches/{branch}",
    operation_id = "delete_branch",
    tag = "history",
    security(("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        ("branch" = String, Path, description = "Branch name, with / encoded as %2F"),
    ),
    responses(
        (status = 204, description = "Deleted as a push that deletes it would: open pull requests from or into it are declined and push webhooks are queued"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "forbidden: below developer, or the token lacks repo:write; or csrf_required; branch_permission: a branch permission you are not exempt from forbids deleting it", body = ErrorBody),
        (status = 404, description = "not_found: the repository; unknown_ref: no such branch", body = ErrorBody),
        (status = 409, description = "default_branch: the default branch can't be deleted; branch_moved: the branch moved while it was being deleted, nothing was deleted", body = ErrorBody),
    )
)]
pub async fn delete_branch(
    State(state): State<AppState>,
    auth: Auth,
    Path((owner, name, branch)): Path<(String, String, String)>,
) -> Result<StatusCode, AppError> {
    let repo = auth::repo(&state, Some(&auth), &owner, &name, Action::Write)
        .await?
        .repo;
    let (db, store, user) = (state.db.clone(), state.repos.clone(), auth.user.id);
    detached(&state, async move {
        let tip = store
            .branch_tip(&repo.owner, &repo.name, &branch)
            .await?
            .ok_or(AppError::UnknownRef)?;
        if branch == repo.default_branch {
            return Err(AppError::Conflict {
                code: "default_branch",
                message: format!("{branch} is the default branch and can't be deleted"),
            });
        }
        let rules =
            branch_permissions::rules(&mut *db.acquire().await?, repo.id, Some(user)).await?;
        if let Some(reason) = undeletable(&rules, &branch) {
            return Err(AppError::Restricted(reason));
        }
        if !store
            .delete_branch(&repo.owner, &repo.name, &branch, &tip)
            .await?
        {
            return Err(AppError::Conflict {
                code: "branch_moved",
                message: format!("{branch} moved during the delete; reload and try again"),
            });
        }
        tracing::info!(repo = repo.id, %branch, sha = tip.as_str(), by = user, "branch deleted");
        let updates = [RefUpdate {
            old: Some(tip.as_str().to_owned()),
            new: None,
            name: format!("refs/heads/{branch}"),
        }];
        for line in hook::moved(&db, &store, &repo, user, &updates).await {
            tracing::warn!(repo = repo.id, %branch, %line, "branch deletion side effect failed");
        }
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/tags",
    tag = "history",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        Page,
    ),
    responses(
        (status = 200, description = "Tags that point at commits, newest commit first then by name, 50 per page, with the message and tagger of annotated tags", body = TagPage),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found, also for a private repository you cannot read", body = ErrorBody),
        (status = 422, description = "invalid page", body = ErrorBody),
    )
)]
pub async fn tags(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(page): Query<Page>,
) -> Result<Json<TagPage>, AppError> {
    let repo = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read)
        .await?
        .repo;
    let page = number(&page)?;
    let repos = state.repos.clone();
    let listing = detached(&state, async move {
        Ok(repos.tags(&repo.owner, &repo.name, page).await?)
    })
    .await?;
    Ok(Json(TagPage {
        tags: listing.items,
        more: listing.more,
    }))
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::pulls::tests::{PULLS, Team, feature, open, team};
    use super::super::testing::{Reply, TestApp};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    fn shas(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|commit| commit["sha"].as_str().unwrap())
            .collect()
    }

    fn names(list: &Value) -> Vec<&str> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect()
    }

    async fn public(app: &TestApp) -> String {
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "public").await;
        alice
    }

    fn tag(app: &TestApp, name: &str, target: &str, message: Option<&str>) {
        let repo = app.git("alice", "kibotos");
        let object = repo
            .find_object(git2::Oid::from_str(target).unwrap(), None)
            .unwrap();
        match message {
            Some(message) => {
                let who = git2::Signature::now("Tia", "tia@example.com").unwrap();
                repo.tag(name, &object, &who, message, false).unwrap();
            }
            None => {
                repo.tag_lightweight(name, &object, false).unwrap();
            }
        }
    }

    #[sqlx::test]
    async fn commits_page_through_the_default_branch_or_a_ref(db: PgPool) {
        let app = TestApp::new(db).await;
        public(&app).await;
        let mut main: Vec<String> = (0..55)
            .map(|n| {
                let content = n.to_string();
                app.commit("alice", "kibotos", "main", &[("n.txt", content.as_bytes())])
            })
            .collect();
        main.reverse();
        let feature = app.commit("alice", "kibotos", "feature/x", &[("f", b"f")]);

        let reply = app.get("/repos/alice/kibotos/commits").send().await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(shas(&reply.json["commits"]), main[..50]);
        assert_eq!(reply.json["more"], true);
        let newest = &reply.json["commits"][0];
        assert_eq!(newest["short"], main[0][..7]);
        assert_eq!(newest["subject"], "x");
        assert_eq!(newest["parents"], json!([main[1]]));
        assert_eq!(
            (&newest["author"]["name"], &newest["committer"]["email"]),
            (&json!("A"), &json!("a@example.com"))
        );
        let time = newest["author"]["time"].as_str().unwrap();
        time::OffsetDateTime::parse(time, &time::format_description::well_known::Rfc3339).unwrap();

        let reply = app.get("/repos/alice/kibotos/commits?page=2").send().await;
        assert_eq!(shas(&reply.json["commits"]), main[50..]);
        assert_eq!(reply.json["more"], false);
        let reply = app.get("/repos/alice/kibotos/commits?page=9").send().await;
        assert_eq!(
            reply.json,
            json!({ "commits": [], "more": false, "exists": true })
        );

        for query in [
            "ref=feature/x",
            "ref=refs/heads/feature/x",
            &format!("ref={feature}"),
        ] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/commits?{query}"))
                .send()
                .await;
            assert_eq!(shas(&reply.json["commits"]), [feature.as_str()], "{query}");
        }
    }

    #[sqlx::test]
    async fn commits_filter_by_file_or_folder(db: PgPool) {
        let app = TestApp::new(db).await;
        public(&app).await;
        let first = app.commit(
            "alice",
            "kibotos",
            "main",
            &[("src/lib.rs", b"a"), ("README.md", b"r")],
        );
        let readme = app.commit("alice", "kibotos", "main", &[("README.md", b"r2")]);
        let lib = app.commit("alice", "kibotos", "main", &[("src/lib.rs", b"b")]);
        for (path, want) in [
            ("src/lib.rs", vec![lib.as_str(), first.as_str()]),
            ("src", vec![lib.as_str(), first.as_str()]),
            ("README.md", vec![readme.as_str(), first.as_str()]),
            ("missing", vec![]),
        ] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/commits?path={path}"))
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::OK, "{path}");
            assert_eq!(shas(&reply.json["commits"]), want, "{path}");
            assert_eq!(reply.json["exists"], !want.is_empty(), "{path}");
        }
    }

    #[sqlx::test]
    async fn a_commit_shows_its_message_and_highlighted_diff(db: PgPool) {
        let app = TestApp::new(db).await;
        public(&app).await;
        let body = (1..=12)
            .map(|n| format!("fn f{n}() {{}}\n"))
            .collect::<Vec<_>>()
            .concat();
        let base = app.commit(
            "alice",
            "kibotos",
            "main",
            &[
                ("src/lib.rs", body.as_bytes()),
                ("logo.png", PNG),
                ("docs/old.md", b"a\nb\n"),
            ],
        );
        let repo = app.git("alice", "kibotos");
        let parent = repo
            .find_commit(git2::Oid::from_str(&base).unwrap())
            .unwrap();
        let mut update = git2::build::TreeUpdateBuilder::new();
        let moved = body.replace("fn f3() {}", "fn f3() { println!(\"<hi>\"); }");
        update
            .remove("src/lib.rs")
            .remove("docs/old.md")
            .upsert(
                "src/core.rs",
                repo.blob(moved.as_bytes()).unwrap(),
                git2::FileMode::Blob,
            )
            .upsert(
                "logo.png",
                repo.blob(&[PNG, b"\0"].concat()).unwrap(),
                git2::FileMode::Blob,
            );
        let tree = repo
            .find_tree(
                update
                    .create_updated(&repo, &parent.tree().unwrap())
                    .unwrap(),
            )
            .unwrap();
        let who = git2::Signature::now("Ann", "ann@example.com").unwrap();
        let id = repo
            .commit(
                Some("refs/heads/main"),
                &who,
                &who,
                "Move lib to core\n\nAnd <greet>.\n",
                &tree,
                &[&parent],
            )
            .unwrap()
            .to_string();

        let reply = app
            .get(&format!(
                "/repos/alice/kibotos/commits/{}",
                id[..7].to_uppercase()
            ))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let commit = &reply.json;
        assert_eq!(commit["sha"], id);
        assert_eq!(commit["subject"], "Move lib to core");
        assert_eq!(commit["body"], "And <greet>.");
        assert_eq!(commit["author"]["name"], "Ann");
        assert_eq!(commit["parents"], json!([base]));
        let diff = &commit["diff"];
        assert_eq!(
            (
                &diff["changed"],
                &diff["additions"],
                &diff["deletions"],
                &diff["truncated"]
            ),
            (&json!(3), &json!(1), &json!(3), &json!(false))
        );
        let files: Vec<_> = diff["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                (
                    file["path"].as_str().unwrap(),
                    file["status"].as_str().unwrap(),
                    file["old_path"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            files,
            [
                ("docs/old.md", "deleted", None),
                ("logo.png", "modified", None),
                ("src/core.rs", "renamed", Some("src/lib.rs")),
            ]
        );
        assert_eq!(diff["files"][1]["patch"], json!({ "kind": "binary" }));
        let renamed = &diff["files"][2];
        let hunk = &renamed["patch"]["hunks"][0];
        assert_eq!(renamed["patch"]["kind"], "text");
        assert_eq!(
            (&hunk["old_start"], &hunk["new_start"], &hunk["header"]),
            (&json!(1), &json!(1), &json!("@@ -1,6 +1,6 @@"))
        );
        let added = hunk["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|line| line["kind"] == "added")
            .unwrap();
        assert_eq!((&added["old"], &added["new"]), (&Value::Null, &json!(3)));
        let html = added["html"].as_str().unwrap();
        assert!(html.contains("class=\"hl-"), "{html}");
        assert!(html.contains("&lt;hi&gt;"), "{html}");
        assert!(!html.contains("<hi>"), "{html}");
    }

    #[sqlx::test]
    async fn each_diff_line_is_highlighted_in_its_own_file_version(db: PgPool) {
        let app = TestApp::new(db).await;
        public(&app).await;
        let code = |body: &str| format!("fn keep() {{}}\n{body}fn c() {{}}\n");
        app.commit(
            "alice",
            "kibotos",
            "main",
            &[("lib.rs", code("/*\nfn a() {}\nfn b() {}\n*/\n").as_bytes())],
        );
        let id = app.commit(
            "alice",
            "kibotos",
            "main",
            &[("lib.rs", code("fn a() {}\nfn b() {}\n").as_bytes())],
        );

        let reply = app
            .get(&format!("/repos/alice/kibotos/commits/{id}"))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let lines: Vec<(&str, &str)> = reply.json["diff"]["files"][0]["patch"]["hunks"][0]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| {
                (
                    line["kind"].as_str().unwrap(),
                    line["html"].as_str().unwrap(),
                )
            })
            .collect();
        let kinds: Vec<&str> = lines.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            [
                "context", "removed", "context", "context", "removed", "context"
            ]
        );
        for (kind, html) in &lines {
            let comment = html.contains("hl-comment");
            assert_eq!(comment, *kind == "removed", "{kind}: {html}");
            if *kind == "context" {
                assert!(html.contains("hl-storage"), "{html}");
            }
        }
    }

    #[sqlx::test]
    async fn unknown_and_malformed_shas(db: PgPool) {
        let app = TestApp::new(db).await;
        public(&app).await;
        let id = app.commit("alice", "kibotos", "main", &[("a.txt", b"a")]);
        let tree = app
            .git("alice", "kibotos")
            .find_commit(git2::Oid::from_str(&id).unwrap())
            .unwrap()
            .tree_id()
            .to_string();
        for sha in ["0000000", &tree, &format!("{id}0")] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/commits/{sha}"))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::NOT_FOUND, "not_found"),
                "{sha}"
            );
        }
        for sha in ["abc", "zzzzzzz", &"a".repeat(65), "HEAD~1", "main"] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/commits/{sha}"))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", "sha"),
                "{sha}"
            );
        }
    }

    #[sqlx::test]
    async fn bad_queries_are_invalid_and_unknown_refs_not_found(db: PgPool) {
        let app = TestApp::new(db).await;
        public(&app).await;
        let reply = app.get("/repos/alice/kibotos/commits").send().await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::NOT_FOUND, "unknown_ref"),
            "the default branch is unborn"
        );
        app.commit("alice", "kibotos", "main", &[("a.txt", b"a")]);
        let reply = app
            .get("/repos/alice/kibotos/commits?ref=nope")
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::NOT_FOUND, "unknown_ref")
        );
        for (route, field) in [
            ("commits?ref=a..b", "ref"),
            ("commits?ref=HEAD~1", "ref"),
            ("commits?path=../etc", "path"),
            ("commits?path=a//b", "path"),
            ("commits?page=0", "page"),
            ("commits?page=-1", "page"),
            ("branches?page=0", "page"),
            ("tags?page=0", "page"),
        ] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/{route}"))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
                "{route}"
            );
        }
        for route in ["commits?page=x", "branches?page=x", "tags?page=1.5"] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/{route}"))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::BAD_REQUEST, "bad_request"),
                "{route}"
            );
        }
    }

    #[sqlx::test]
    async fn branches_show_divergence_from_the_default(db: PgPool) {
        let app = TestApp::new(db).await;
        public(&app).await;
        let first = app.commit("alice", "kibotos", "main", &[("a", b"1")]);
        let repo = app.git("alice", "kibotos");
        repo.reference(
            "refs/heads/stale",
            git2::Oid::from_str(&first).unwrap(),
            false,
            "x",
        )
        .unwrap();
        app.commit("alice", "kibotos", "main", &[("a", b"2")]);
        app.commit("alice", "kibotos", "wip", &[("w", b"1")]);

        let reply = app.get("/repos/alice/kibotos/branches").send().await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        assert_eq!(reply.json["more"], false);
        let branches = &reply.json["branches"];
        assert_eq!(names(branches)[0], "main");
        assert_eq!(branches[0]["default"], true);
        assert_eq!(branches[0]["divergence"], Value::Null);
        assert!(branches[0]["commit"]["sha"].is_string());
        let divergence = |name: &str| {
            branches
                .as_array()
                .unwrap()
                .iter()
                .find(|branch| branch["name"] == name)
                .unwrap()["divergence"]
                .clone()
        };
        assert_eq!(divergence("stale"), json!({ "ahead": 0, "behind": 1 }));
        assert_eq!(divergence("wip"), json!({ "ahead": 1, "behind": 2 }));
    }

    #[sqlx::test]
    async fn tags_carry_annotations_and_the_repo_counts_refs(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = public(&app).await;
        let shown = app.get("/repos/alice/kibotos").send().await;
        assert_eq!(
            (
                &shown.json["empty"],
                &shown.json["branches"],
                &shown.json["tags"]
            ),
            (&json!(true), &json!(0), &json!(0))
        );
        for route in ["branches", "tags"] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/{route}"))
                .send()
                .await;
            assert_eq!(reply.json, json!({ route: [], "more": false }), "{route}");
        }

        let id = app.commit("alice", "kibotos", "main", &[("a", b"1")]);
        app.commit("alice", "kibotos", "dev", &[("b", b"1")]);
        tag(&app, "v1.0", &id, Some("Release 1.0\n"));
        tag(&app, "v0.1", &id, None);
        let tree = app
            .git("alice", "kibotos")
            .find_commit(git2::Oid::from_str(&id).unwrap())
            .unwrap()
            .tree_id()
            .to_string();
        tag(&app, "tree-tag", &tree, None);

        let reply = app.get("/repos/alice/kibotos/tags").send().await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let tags = &reply.json["tags"];
        assert_eq!(names(tags), ["v0.1", "v1.0"]);
        assert_eq!(tags[0]["annotation"], Value::Null);
        assert_eq!(tags[0]["commit"]["sha"], id);
        assert_eq!(tags[1]["annotation"]["message"], "Release 1.0");
        assert_eq!(tags[1]["annotation"]["tagger"]["name"], "Tia");

        let shown = app.get("/repos/alice/kibotos").cookie(&alice).send().await;
        assert_eq!(
            (
                &shown.json["empty"],
                &shown.json["branches"],
                &shown.json["tags"]
            ),
            (&json!(false), &json!(2), &json!(2))
        );
    }

    #[sqlx::test]
    async fn history_follows_repo_access_and_token_scopes(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "private").await;
        let id = app.commit("alice", "kibotos", "main", &[("a.txt", b"a")]);
        let bob = app.signup("bob").await;
        let read = app.token(&alice, &["repo:read"]).await;
        let write = app.token(&alice, &["repo:write"]).await;
        app.make_admin("alice").await;
        let admin_only = app.token(&alice, &["admin"]).await;

        let commit = format!("commits/{id}");
        for route in ["commits", &commit, "branches", "tags"] {
            let uri = format!("/repos/alice/kibotos/{route}");
            let anonymous = app.get(&uri).send().await;
            assert_eq!(
                (anonymous.status, anonymous.code()),
                (StatusCode::NOT_FOUND, "not_found"),
                "{route}"
            );
            let outsider = app.get(&uri).cookie(&bob).send().await;
            assert_eq!(outsider.status, StatusCode::NOT_FOUND, "{route}");
            let scoped = app.get(&uri).bearer(&admin_only).send().await;
            assert_eq!(
                (scoped.status, scoped.code()),
                (StatusCode::FORBIDDEN, "forbidden"),
                "{route}"
            );
            for token in [&read, &write] {
                let reply = app.get(&uri).bearer(token).send().await;
                assert_eq!(reply.status, StatusCode::OK, "{route}");
            }
            let reply = app.get(&uri).cookie(&alice).send().await;
            assert_eq!(reply.status, StatusCode::OK, "{route}");
            let missing = app
                .get(&format!("/repos/alice/nope/{route}"))
                .cookie(&alice)
                .send()
                .await;
            assert_eq!(missing.status, StatusCode::NOT_FOUND, "{route}");
        }
        let bad = app
            .get("/repos/alice/kibotos/commits/xyz")
            .cookie(&bob)
            .send()
            .await;
        assert_eq!(
            bad.status,
            StatusCode::NOT_FOUND,
            "access is checked before the sha"
        );

        std::fs::remove_dir_all(app.dir.path().join("repos/alice/kibotos.git")).unwrap();
        for route in ["commits", &commit, "branches", "tags"] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/{route}"))
                .cookie(&alice)
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::NOT_FOUND, "not_found"),
                "{route} with the directory gone"
            );
        }
    }

    const BRANCHES: &str = "/repos/alice/kibotos/branches";

    fn deletable(listed: &Reply) -> Vec<(&str, bool)> {
        assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
        let mut found: Vec<(&str, bool)> = listed.json["branches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|branch| {
                (
                    branch["name"].as_str().unwrap(),
                    branch["can_delete"].as_bool().unwrap(),
                )
            })
            .collect();
        found.sort_unstable();
        found
    }

    async fn last_event(team: &Team, number: i64) -> Value {
        let reply = team
            .app
            .get(&format!("{PULLS}/{number}/activity"))
            .cookie(&team.alice)
            .send()
            .await;
        let items = reply.json["items"].as_array().unwrap();
        let item = items.iter().rfind(|item| item["kind"] == "event").unwrap();
        json!({ "event": item["event"]["kind"], "actor": item["actor"] })
    }

    #[sqlx::test]
    async fn deleting_a_branch_declines_its_pull_requests_and_queues_a_push_webhook(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        let hook = app
            .post("/repos/alice/kibotos/hooks")
            .cookie(&team.alice)
            .json(json!({ "url": "https://hooks.example.com/in", "events": ["push"] }))
            .send()
            .await;
        assert_eq!(hook.status, StatusCode::CREATED, "{hook:?}");
        let deliveries = format!(
            "/repos/alice/kibotos/hooks/{}/deliveries",
            hook.json["webhook"]["id"]
        );
        feature(&team).await;
        app.branch("alice", "kibotos", "stacked", "feature");
        app.commit("alice", "kibotos", "stacked", &[("more.txt", b"more\n")]);
        open(
            app,
            &team.alice,
            json!({ "title": "On top", "source": "stacked", "target": "feature" }),
        )
        .await;
        let tip = app
            .git("alice", "kibotos")
            .find_reference("refs/heads/feature")
            .unwrap()
            .target()
            .unwrap()
            .to_string();
        assert_eq!(
            deletable(&app.get(BRANCHES).cookie(&team.bob).send().await),
            [("feature", true), ("main", false), ("stacked", true)]
        );

        let deleted = app
            .delete(&format!("{BRANCHES}/feature"))
            .cookie(&team.bob)
            .send()
            .await;
        assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
        assert!(
            app.git("alice", "kibotos")
                .find_reference("refs/heads/feature")
                .is_err()
        );
        for number in [1, 2] {
            assert_eq!(
                last_event(&team, number).await,
                json!({ "event": "declined", "actor": "bob" }),
                "#{number}, declined by the deletion rather than a later read"
            );
        }
        let queued = app.get(&deliveries).cookie(&team.alice).send().await;
        let queued = queued.json["deliveries"].as_array().unwrap();
        assert_eq!(queued.len(), 1, "{queued:?}");
        let detail = app
            .get(&format!("{deliveries}/{}", queued[0]["id"]))
            .cookie(&team.alice)
            .send()
            .await;
        let body = &detail.json["request"]["body"];
        assert_eq!(
            (
                &body["ref"],
                &body["before"],
                &body["after"],
                &body["head_commit"]
            ),
            (
                &json!("refs/heads/feature"),
                &json!(tip),
                &Value::Null,
                &Value::Null
            )
        );
        assert_eq!(body["sender"], json!({ "username": "bob" }));

        let again = app
            .delete(&format!("{BRANCHES}/feature"))
            .cookie(&team.bob)
            .send()
            .await;
        assert_eq!(
            (again.status, again.code()),
            (StatusCode::NOT_FOUND, "unknown_ref")
        );
    }

    #[sqlx::test]
    async fn branch_deletion_needs_push_access_and_honours_branch_permissions(db: PgPool) {
        let team = team(db, "private").await;
        let app = &team.app;
        app.branch("alice", "kibotos", "topic/x", "main");
        app.branch("alice", "kibotos", "release/1", "main");
        for rule in [
            json!({ "matcher": { "kind": "branch", "value": "feature" }, "kind": "no_deletes", "exempt": ["bob"] }),
            json!({ "matcher": { "kind": "pattern", "value": "release/*" }, "kind": "read_only" }),
        ] {
            let added = app
                .post("/repos/alice/kibotos/branch-permissions")
                .cookie(&team.alice)
                .json(rule)
                .send()
                .await;
            assert_eq!(added.status, StatusCode::CREATED, "{added:?}");
        }
        let read = app.token(&team.bob, &["repo:read"]).await;
        let write = app.token(&team.bob, &["repo:write"]).await;
        let delete = |branch: &str| app.delete(&format!("{BRANCHES}/{branch}"));
        let refusals = [
            (
                delete("feature"),
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
            ),
            (
                delete("feature").cookie(&team.dave),
                StatusCode::NOT_FOUND,
                "not_found",
            ),
            (
                delete("feature").cookie(&team.carol),
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
            (
                delete("feature").bearer(&read),
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
            (
                delete("feature").cookie(&team.bob).no_csrf(),
                StatusCode::FORBIDDEN,
                "csrf_required",
            ),
            (
                delete("nope").cookie(&team.alice),
                StatusCode::NOT_FOUND,
                "unknown_ref",
            ),
            (
                delete("a..b").cookie(&team.alice),
                StatusCode::NOT_FOUND,
                "unknown_ref",
            ),
            (
                delete("main").cookie(&team.alice),
                StatusCode::CONFLICT,
                "default_branch",
            ),
            (
                delete("feature").cookie(&team.alice),
                StatusCode::FORBIDDEN,
                "branch_permission",
            ),
            (
                delete("release%2F1").bearer(&write),
                StatusCode::FORBIDDEN,
                "branch_permission",
            ),
        ];
        for (call, status, code) in refusals {
            let reply = call.send().await;
            assert_eq!((reply.status, reply.code()), (status, code), "{reply:?}");
        }
        let refused = delete("feature").cookie(&team.alice).send().await;
        assert_eq!(
            refused.json["error"]["message"],
            "refs/heads/feature refused: feature can't be deleted (branch permission \"feature\"); ask a repo admin for an exemption"
        );
        assert_eq!(
            deletable(&app.get(BRANCHES).cookie(&team.alice).send().await),
            [
                ("feature", false),
                ("main", false),
                ("release/1", false),
                ("topic/x", true)
            ]
        );
        assert_eq!(
            deletable(&app.get(BRANCHES).cookie(&team.carol).send().await),
            [
                ("feature", false),
                ("main", false),
                ("release/1", false),
                ("topic/x", false)
            ]
        );
        assert_eq!(
            deletable(&app.get(BRANCHES).bearer(&read).send().await)[0],
            ("feature", false),
            "a read-only token can't delete"
        );
        assert_eq!(
            deletable(&app.get(BRANCHES).cookie(&team.bob).send().await)[0],
            ("feature", true),
            "bob is exempt"
        );

        for branch in ["feature", "topic%2Fx"] {
            let reply = delete(branch).bearer(&write).send().await;
            assert_eq!(reply.status, StatusCode::NO_CONTENT, "{branch}: {reply:?}");
        }
        assert_eq!(
            deletable(&app.get(BRANCHES).cookie(&team.alice).send().await),
            [("main", false), ("release/1", false)]
        );
    }
}
