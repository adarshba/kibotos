use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use kibotos_core::Action;
use kibotos_db::repos::Repo;
use kibotos_git::{Content, Entry, Node, Refs, Rev, TreePath};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio_util::io::ReaderStream;
use utoipa::{IntoParams, ToSchema};

use super::{Json, Path, Query};
use crate::app::AppState;
use crate::auth::{self, Auth};
use crate::error::{AppError, ErrorBody};
use crate::git_http::Held;
use crate::render::{self, Links};

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Location {
    /// Branch or tag name, full ref name (refs/heads/… or refs/tags/…) or full commit id; the default branch when absent
    #[serde(rename = "ref")]
    rev: Option<String>,
    /// Path from the repository root; the root when absent
    path: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Contents {
    Tree {
        commit: String,
        path: String,
        entries: Vec<Entry>,
        truncated: bool,
        #[schema(required = true)]
        readme: Option<Readme>,
    },
    Blob {
        commit: String,
        path: String,
        size: u64,
        body: BlobBody,
    },
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Readme {
    path: String,
    html: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BlobBody {
    Text {
        language: String,
        lines: usize,
        html: String,
    },
    Image,
    Binary,
    Large,
}

pub(super) fn locate(repo: &Repo, location: &Location) -> Result<(Rev, TreePath), AppError> {
    let rev = match &location.rev {
        Some(text) => Rev::parse(text).ok_or_else(|| {
            AppError::invalid("ref", "ref must be a branch, a tag or a full commit id")
        })?,
        None => Rev::parse(&repo.default_branch).ok_or(AppError::NotFound)?,
    };
    let path = TreePath::parse(location.path.as_deref().unwrap_or_default()).ok_or_else(|| {
        AppError::invalid(
            "path",
            "path must be relative, without empty, '.' or '..' segments",
        )
    })?;
    Ok((rev, path))
}

fn present(node: Node, path: &TreePath, repo: &Repo, rev: &Rev, images: Arc<[u8]>) -> Contents {
    let path = path.as_str().to_owned();
    match node {
        Node::Tree {
            commit,
            entries,
            truncated,
            readme,
        } => {
            let links = Links {
                owner: repo.owner.clone(),
                name: repo.name.clone(),
                rev: rev.as_str().to_owned(),
                commit: commit.clone(),
                images,
            };
            Contents::Tree {
                readme: readme.map(|(path, text)| Readme {
                    html: render::markdown(&text, &path, &links),
                    path,
                }),
                commit,
                path,
                entries,
                truncated,
            }
        }
        Node::Blob { commit, size, body } => Contents::Blob {
            body: match body {
                kibotos_git::Body::Text(text) => {
                    let highlighted = render::highlight(&path, &text);
                    BlobBody::Text {
                        language: highlighted.language,
                        lines: highlighted.lines,
                        html: highlighted.html,
                    }
                }
                kibotos_git::Body::Image => BlobBody::Image,
                kibotos_git::Body::Binary => BlobBody::Binary,
                kibotos_git::Body::Large => BlobBody::Large,
            },
            commit,
            path,
            size,
        },
    }
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/refs",
    tag = "files",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
    ),
    responses(
        (status = 200, description = "Branches, default branch first then by name, and tags by name, each with its commit", body = Refs),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found, also for a private repository you cannot read", body = ErrorBody),
    )
)]
pub async fn refs(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
) -> Result<Json<Refs>, AppError> {
    let repo = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read)
        .await?
        .repo;
    Ok(Json(state.repos.refs(&repo.owner, &repo.name).await?))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/contents",
    tag = "files",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        Location,
    ),
    responses(
        (status = 200, description = "A directory listing (folders first, at most 2,000 entries, with its rendered README) or a file: highlighted text up to 256 KiB, escaped text up to 1 MiB, or image, binary or large", body = Contents),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "unknown_ref: no branch, tag or commit by that name; not_found: the repository or path does not exist", body = ErrorBody),
        (status = 422, description = "invalid ref or path", body = ErrorBody),
    )
)]
pub async fn contents(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(location): Query<Location>,
) -> Result<Json<Contents>, AppError> {
    let repo = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read)
        .await?
        .repo;
    let (rev, path) = locate(&repo, &location)?;
    let node = state
        .repos
        .node(&repo.owner, &repo.name, &rev, &path)
        .await?;
    let images = state.image_key().await?;
    let contents =
        tokio::task::spawn_blocking(move || present(node, &path, &repo, &rev, images)).await?;
    Ok(Json(contents))
}

#[utoipa::path(
    get,
    path = "/repos/{owner}/{name}/raw",
    tag = "files",
    security((), ("session" = []), ("token" = [])),
    params(
        ("owner" = String, Path, description = "Owner name"),
        ("name" = String, Path, description = "Repository name"),
        Location,
    ),
    responses(
        (status = 200, description = "The file's bytes, streamed: text as text/plain; charset=utf-8, PNG, JPEG, GIF, WebP and AVIF as their type, anything else as an application/octet-stream attachment. Always nosniff with a sandbox CSP", content_type = "application/octet-stream", body = Vec<u8>),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "unknown_ref: no branch, tag or commit by that name; not_found: the repository or file does not exist, or the path is a directory", body = ErrorBody),
        (status = 422, description = "invalid ref or path", body = ErrorBody),
    )
)]
pub async fn raw(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path((owner, name)): Path<(String, String)>,
    Query(location): Query<Location>,
) -> Result<Response, AppError> {
    let repo = auth::repo(&state, auth.as_ref(), &owner, &name, Action::Read)
        .await?
        .repo;
    let (rev, path) = locate(&repo, &location)?;
    let permit = state
        .git_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(AppError::internal)?;
    let raw = state
        .repos
        .raw(&repo.owner, &repo.name, &rev, &path)
        .await?;
    let (content_type, disposition) = match raw.content {
        Content::Text => ("text/plain; charset=utf-8", "inline"),
        Content::Image(mime) => (mime, "inline"),
        Content::Binary => ("application/octet-stream", "attachment"),
    };
    let file = path.as_str().rsplit('/').next().unwrap_or_default();
    let fallback: String = file
        .chars()
        .map(|c| match c {
            ' '..='~' if c != '"' && c != '\\' => c,
            _ => '_',
        })
        .collect();
    let disposition = format!(
        "{disposition}; filename=\"{fallback}\"; filename*=UTF-8''{}",
        utf8_percent_encode(file, NON_ALPHANUMERIC)
    );
    let size = raw.size;
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
            (header::CONTENT_LENGTH, size.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'".to_owned(),
            ),
            (header::CACHE_CONTROL, "private, no-cache".to_owned()),
        ],
        Body::from_stream(ReaderStream::new(Held::new(raw, permit))),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use axum::http::{Request, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    use super::super::testing::{Raw, TestApp};

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    const README: &[u8] =
        b"# Hello\n\n![logo](logo.png) [code](src/)\n\n<script>alert(1)</script>\n";

    async fn sample(app: &TestApp, visibility: &str) -> (String, String) {
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", visibility).await;
        let commit = app.commit(
            "alice",
            "kibotos",
            "main",
            &[
                ("README.md", README),
                ("src/main.rs", b"fn main() {\n    println!(\"<hi>\");\n}\n"),
                ("logo.png", PNG),
                ("data.bin", b"a\0b"),
                ("page.html", b"<script>alert(1)</script>"),
                ("we\"ird näme.txt", b"x"),
            ],
        );
        (alice, commit)
    }

    async fn raw(app: &TestApp, query: &str) -> Raw {
        let uri = format!("/api/v1/repos/alice/kibotos/raw?{query}");
        app.request(Request::get(uri).body(axum::body::Body::empty()).unwrap())
            .await
    }

    fn names(entries: &Value) -> Vec<&str> {
        entries
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["name"].as_str().unwrap())
            .collect()
    }

    #[sqlx::test]
    async fn refs_list_the_default_branch_first(db: PgPool) {
        let app = TestApp::new(db).await;
        let (_alice, main) = sample(&app, "public").await;
        let feature = app.commit("alice", "kibotos", "feature/x", &[("f", b"f")]);
        app.commit("alice", "kibotos", "alpha", &[("a", b"a")]);

        let reply = app.get("/repos/alice/kibotos/refs").send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json["default_branch"], "main");
        assert_eq!(
            reply.json["branches"][0],
            json!({ "name": "main", "commit": main })
        );
        assert_eq!(
            names(&reply.json["branches"]),
            ["main", "alpha", "feature/x"]
        );
        assert_eq!(reply.json["branches"][2]["commit"], feature);
        assert_eq!(reply.json["tags"], json!([]));
    }

    #[sqlx::test]
    async fn private_files_follow_repo_access_and_token_scopes(db: PgPool) {
        let app = TestApp::new(db).await;
        let (alice, _) = sample(&app, "private").await;
        let bob = app.signup("bob").await;
        let read = app.token(&alice, &["repo:read"]).await;
        app.make_admin("alice").await;
        let admin_only = app.token(&alice, &["admin"]).await;

        for route in ["refs", "contents", "raw?path=README.md"] {
            let uri = format!("/repos/alice/kibotos/{route}");
            let anonymous = app.get(&uri).send().await;
            assert_eq!(anonymous.status, StatusCode::NOT_FOUND, "{route}");
            let outsider = app.get(&uri).cookie(&bob).send().await;
            assert_eq!(outsider.status, StatusCode::NOT_FOUND, "{route}");
            let scoped = app.get(&uri).bearer(&admin_only).send().await;
            assert_eq!(scoped.code(), "forbidden", "{route}");
            let missing = app
                .get(&format!("/repos/alice/nope/{route}"))
                .cookie(&alice)
                .send()
                .await;
            assert_eq!(missing.status, StatusCode::NOT_FOUND, "{route}");
        }
        for route in ["refs", "contents"] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/{route}"))
                .bearer(&read)
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::OK, "{route}");
        }
    }

    #[sqlx::test]
    async fn the_root_lists_folders_first_with_a_rendered_readme(db: PgPool) {
        let app = TestApp::new(db).await;
        let (_alice, commit) = sample(&app, "public").await;
        let reply = app.get("/repos/alice/kibotos/contents").send().await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
        let tree = &reply.json;
        assert_eq!(tree["kind"], "tree");
        assert_eq!(tree["commit"], commit);
        assert_eq!(tree["path"], "");
        assert_eq!(tree["truncated"], false);
        assert_eq!(
            names(&tree["entries"]),
            [
                "src",
                "README.md",
                "data.bin",
                "logo.png",
                "page.html",
                "we\"ird näme.txt"
            ]
        );
        assert_eq!(
            tree["entries"][0],
            json!({ "name": "src", "path": "src", "kind": "tree", "size": null })
        );
        assert_eq!(tree["entries"][1]["size"], README.len());
        let html = tree["readme"]["html"].as_str().unwrap();
        assert_eq!(tree["readme"]["path"], "README.md");
        assert!(
            html.contains(r#"<h1 id="user-content-hello">Hello</h1>"#),
            "{html}"
        );
        assert!(
            html.contains(&format!(
                "src=\"/api/v1/repos/alice/kibotos/raw?ref={commit}&amp;path=logo.png\""
            )),
            "{html}"
        );
        assert!(
            html.contains("href=\"/alice/kibotos/tree/main/src\""),
            "{html}"
        );
        assert!(!html.contains("<script"), "{html}");
    }

    #[sqlx::test]
    async fn blobs_come_highlighted_or_flagged(db: PgPool) {
        let app = TestApp::new(db).await;
        sample(&app, "public").await;
        let reply = app
            .get("/repos/alice/kibotos/contents?path=src/main.rs")
            .send()
            .await;
        assert_eq!(reply.json["kind"], "blob");
        assert_eq!(reply.json["path"], "src/main.rs");
        let body = &reply.json["body"];
        assert_eq!(
            (&body["kind"], &body["language"], &body["lines"]),
            (&json!("text"), &json!("Rust"), &json!(3))
        );
        let html = body["html"].as_str().unwrap();
        assert!(html.contains("class=\"hl-"), "{html}");
        assert!(html.contains("&lt;hi&gt;"), "{html}");

        for (path, kind) in [("logo.png", "image"), ("data.bin", "binary")] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/contents?path={path}"))
                .send()
                .await;
            assert_eq!(reply.json["body"], json!({ "kind": kind }), "{path}");
        }
    }

    #[sqlx::test]
    async fn big_files_are_large_and_long_text_is_escaped_plain(db: PgPool) {
        let app = TestApp::new(db).await;
        sample(&app, "public").await;
        let big = vec![b'x'; 1024 * 1024 + 1];
        let long = "let x = \"<b>\";\n".repeat(20_000);
        app.commit(
            "alice",
            "kibotos",
            "main",
            &[("big.txt", &big), ("long.rs", long.as_bytes())],
        );

        let reply = app
            .get("/repos/alice/kibotos/contents?path=big.txt")
            .send()
            .await;
        assert_eq!(reply.json["size"], 1024 * 1024 + 1);
        assert_eq!(reply.json["body"], json!({ "kind": "large" }));
        let reply = app
            .get("/repos/alice/kibotos/contents?path=long.rs")
            .send()
            .await;
        let body = &reply.json["body"];
        assert_eq!(
            (&body["kind"], &body["lines"]),
            (&json!("text"), &json!(20_000))
        );
        let html = body["html"].as_str().unwrap();
        assert!(!html.contains("<span"), "not highlighted");
        assert!(
            html.starts_with("let x = &quot;&lt;b&gt;&quot;;\n"),
            "{}",
            &html[..40]
        );
    }

    #[sqlx::test]
    async fn refs_resolve_by_branch_tag_or_commit_and_default_to_the_default_branch(db: PgPool) {
        let app = TestApp::new(db).await;
        let (_alice, main) = sample(&app, "public").await;
        let trunk = app.commit("alice", "kibotos", "feature/x", &[("only.txt", b"x")]);
        for query in ["ref=feature/x", "ref=feature%2Fx", &format!("ref={trunk}")] {
            let reply = app
                .get(&format!("/repos/alice/kibotos/contents?{query}"))
                .send()
                .await;
            assert_eq!(reply.json["commit"], trunk, "{query}");
            assert_eq!(names(&reply.json["entries"]), ["only.txt"]);
        }
        let reply = app
            .get(&format!(
                "/repos/alice/kibotos/contents?ref={main}&path=src"
            ))
            .send()
            .await;
        assert_eq!(reply.json["path"], "src");
        assert_eq!(reply.json["entries"][0]["path"], "src/main.rs");

        let repo_id: (i64,) = sqlx::query_as("select id from repos")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
        kibotos_db::repos::record_push(&app.state.db, repo_id.0, "feature/x")
            .await
            .unwrap();
        let reply = app.get("/repos/alice/kibotos/contents").send().await;
        assert_eq!(reply.json["commit"], trunk, "the default branch moved");
    }

    #[sqlx::test]
    async fn missing_refs_and_paths_are_not_found_and_bad_ones_invalid(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        app.repo(&alice, "kibotos", "public").await;
        let empty = app.get("/repos/alice/kibotos/contents").send().await;
        assert_eq!(
            empty.status,
            StatusCode::NOT_FOUND,
            "an empty repo has no tree yet"
        );
        app.commit("alice", "kibotos", "main", &[("a.txt", b"a")]);

        for (query, code) in [
            ("ref=nope", "unknown_ref"),
            ("ref=nope&path=a.txt", "unknown_ref"),
            ("ref=refs/tags/main", "unknown_ref"),
            (&format!("ref={}", "0".repeat(40)), "unknown_ref"),
            ("path=missing", "not_found"),
            ("path=a.txt/x", "not_found"),
            ("ref=main&path=missing", "not_found"),
        ] {
            for route in ["contents", "raw"] {
                let reply = app
                    .get(&format!("/repos/alice/kibotos/{route}?{query}"))
                    .send()
                    .await;
                assert_eq!(
                    (reply.status, reply.code()),
                    (StatusCode::NOT_FOUND, code),
                    "{route}?{query}"
                );
            }
        }
        for (query, field) in [
            ("ref=a..b", "ref"),
            ("ref=", "ref"),
            ("ref=a%00b", "ref"),
            ("path=../etc", "path"),
            ("path=a//b", "path"),
            ("path=/a.txt", "path"),
            ("path=a%00b", "path"),
        ] {
            for route in ["contents", "raw"] {
                let reply = app
                    .get(&format!("/repos/alice/kibotos/{route}?{query}"))
                    .send()
                    .await;
                assert_eq!(
                    (reply.status, reply.code(), reply.field()),
                    (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
                    "{route}?{query}"
                );
            }
        }
    }

    #[sqlx::test]
    async fn raw_sends_bytes_with_safe_headers(db: PgPool) {
        let app = TestApp::new(db).await;
        sample(&app, "public").await;

        let reply = raw(&app, "path=src/main.rs").await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.body, b"fn main() {\n    println!(\"<hi>\");\n}\n");
        assert_eq!(reply.header("content-length"), reply.body.len().to_string());
        for (name, value) in [
            ("content-type", "text/plain; charset=utf-8"),
            (
                "content-disposition",
                "inline; filename=\"main.rs\"; filename*=UTF-8''main%2Ers",
            ),
            ("x-content-type-options", "nosniff"),
            ("content-security-policy", "sandbox; default-src 'none'"),
            ("cache-control", "private, no-cache"),
        ] {
            assert_eq!(reply.header(name), value, "{name}");
        }

        let reply = raw(&app, "ref=main&path=logo.png").await;
        assert_eq!(
            (reply.header("content-type"), reply.body.as_slice()),
            ("image/png", PNG)
        );
        assert!(reply.header("content-disposition").starts_with("inline;"));

        let reply = raw(&app, "path=data.bin").await;
        assert_eq!(reply.header("content-type"), "application/octet-stream");
        assert!(
            reply
                .header("content-disposition")
                .starts_with("attachment;")
        );

        let reply = raw(&app, "path=page.html").await;
        assert_eq!(
            reply.header("content-type"),
            "text/plain; charset=utf-8",
            "never HTML"
        );

        let reply = raw(&app, "path=we%22ird%20n%C3%A4me.txt").await;
        assert_eq!(
            reply.header("content-disposition"),
            "inline; filename=\"we_ird n_me.txt\"; filename*=UTF-8''we%22ird%20n%C3%A4me%2Etxt"
        );
    }

    #[sqlx::test]
    async fn raw_refuses_directories_and_missing_files(db: PgPool) {
        let app = TestApp::new(db).await;
        sample(&app, "public").await;
        for query in ["", "path=src", "path=nope", "ref=nope&path=README.md"] {
            let reply = raw(&app, query).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{query}");
            assert_eq!(reply.header("content-type"), "application/json");
        }
    }
}
