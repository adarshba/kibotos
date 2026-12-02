use axum::http::{Method, Uri, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rust_embed::{Embed, EmbeddedFile};
use sha2::{Digest, Sha256};

use crate::error::AppError;

#[derive(Embed)]
#[folder = "../../web/build/"]
#[allow_missing = true]
struct Assets;

const IMMUTABLE: &str = "_app/immutable/";
const POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'";

pub async fn serve(method: Method, uri: Uri) -> Result<Response, AppError> {
    if method != Method::GET && method != Method::HEAD {
        return Err(AppError::NotFound);
    }
    let path = uri.path().trim_start_matches('/');
    let first = path.split('/').next().unwrap_or_default();
    if matches!(first, "api" | "healthz" | "readyz") {
        return Err(AppError::NotFound);
    }
    // Debug builds read assets from disk, and rust-embed serves escaping symlinks and turns `\` into `/`.
    let plain = !path.contains('\\')
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."));
    if let Some(file) = plain.then(|| Assets::get(path)).flatten() {
        return Ok(asset(path, file));
    }
    if first == "_app" {
        return Err(AppError::NotFound);
    }
    Assets::get("index.html")
        .map(|file| asset("index.html", file))
        .ok_or(AppError::NotFound)
}

fn policy(file: &EmbeddedFile) -> String {
    let mut sources = vec!["'self'".to_owned()];
    if file.metadata.mimetype() == "text/html" {
        for script in String::from_utf8_lossy(&file.data)
            .split("<script>")
            .skip(1)
        {
            if let Some((script, _)) = script.split_once("</script>") {
                let hash = STANDARD.encode(Sha256::digest(script.as_bytes()));
                sources.push(format!("'sha256-{hash}'"));
            }
        }
    }
    format!("script-src {}; {POLICY}", sources.join(" "))
}

fn asset(path: &str, file: EmbeddedFile) -> Response {
    let cache = if path.starts_with(IMMUTABLE) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [(header::CONTENT_TYPE, file.metadata.mimetype().to_owned())],
        [
            (header::CACHE_CONTROL, cache),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "same-origin"),
        ],
        [(header::CONTENT_SECURITY_POLICY, policy(&file))],
        file.data,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use super::*;

    async fn send(
        method: Method,
        uri: &str,
    ) -> (StatusCode, Option<String>, Option<String>, String) {
        let res = Router::new()
            .fallback(serve)
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let header = |name| {
            res.headers()
                .get(name)
                .map(|value| value.to_str().unwrap().to_owned())
        };
        let kind = header(header::CONTENT_TYPE);
        let cache = header(header::CACHE_CONTROL);
        let status = res.status();
        let body = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (
            status,
            kind,
            cache,
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    fn index() -> String {
        let file = Assets::get("index.html").expect("web/build is missing; run `make web`");
        String::from_utf8(file.data.into_owned()).unwrap()
    }

    #[tokio::test]
    async fn root_serves_index() {
        let (status, kind, cache, body) = send(Method::GET, "/").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kind.as_deref(), Some("text/html"));
        assert_eq!(cache.as_deref(), Some("no-cache"));
        assert_eq!(body, index());
    }

    #[tokio::test]
    async fn pages_refuse_framing_and_remote_images() {
        let res = Router::new()
            .fallback(serve)
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let headers = res.headers();
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        let directives: Vec<&str> = policy.split("; ").collect();
        let scripts = directives
            .iter()
            .find_map(|directive| directive.strip_prefix("script-src "))
            .unwrap_or_else(|| panic!("no script-src in {policy}"));
        let hashes: Vec<&str> = scripts
            .split(' ')
            .filter(|source| source.starts_with("'sha256-") && source.ends_with('\''))
            .collect();
        assert_eq!(
            hashes.len(),
            index().matches("<script>").count(),
            "one hash per inline script: {policy}"
        );
        assert!(scripts.starts_with("'self' "), "{policy}");
        for expected in [
            "default-src 'self'",
            "style-src 'self' 'unsafe-inline'",
            "img-src 'self' data:",
            "connect-src 'self'",
            "object-src 'none'",
            "base-uri 'self'",
            "form-action 'self'",
            "frame-ancestors 'none'",
        ] {
            assert!(directives.contains(&expected), "{expected} in {policy}");
        }
        assert_eq!(headers[header::REFERRER_POLICY], "same-origin");
    }

    #[tokio::test]
    async fn unknown_page_falls_back_to_index() {
        let (status, kind, _, body) = send(Method::GET, "/some/repo.name").await;
        assert_eq!(
            (status, kind.as_deref()),
            (StatusCode::OK, Some("text/html"))
        );
        assert_eq!(body, index());
    }

    #[tokio::test]
    async fn immutable_asset_is_cached_for_a_year() {
        let path = Assets::iter()
            .find(|path| path.starts_with(IMMUTABLE) && path.ends_with(".js"))
            .expect("web/build has no immutable js; run `make web`");
        let (status, kind, cache, _) = send(Method::GET, &format!("/{path}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kind.as_deref(), Some("text/javascript"));
        assert_eq!(
            cache.as_deref(),
            Some("public, max-age=31536000, immutable")
        );
    }

    #[tokio::test]
    async fn missing_app_chunk_is_not_found_instead_of_index_html() {
        let (status, kind, _, _) = send(Method::GET, "/_app/immutable/chunks/gone.js").await;
        assert_eq!(
            (status, kind.as_deref()),
            (StatusCode::NOT_FOUND, Some("application/json"))
        );
    }

    #[tokio::test]
    async fn api_and_probe_paths_never_fall_back() {
        for uri in ["/api", "/api/nope", "/healthz/x", "/readyz/x"] {
            let (status, kind, _, _) = send(Method::GET, uri).await;
            assert_eq!(
                (status, kind.as_deref()),
                (StatusCode::NOT_FOUND, Some("application/json")),
                "{uri}"
            );
        }
    }

    #[tokio::test]
    async fn non_get_is_not_found() {
        let (status, _, _, _) = send(Method::POST, "/some/repo").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn traversal_does_not_escape_build() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("secret"), "secret").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path().join("secret"), &link).unwrap();
        let link = link.to_str().unwrap();
        let up = "/..".repeat(env!("CARGO_MANIFEST_DIR").matches('/').count() + 2);
        for uri in [
            "/../../Cargo.toml".to_owned(),
            "/../../crates/server/Cargo.toml".to_owned(),
            format!("{up}{link}"),
            format!("/{}", link.replace('/', "\\")),
        ] {
            let (status, kind, _, body) = send(Method::GET, &uri).await;
            assert_eq!(
                (status, kind.as_deref()),
                (StatusCode::OK, Some("text/html")),
                "{uri}"
            );
            assert_eq!(body, index(), "{uri}");
        }
    }
}
