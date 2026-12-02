use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use utoipa::IntoParams;

use super::Query;
use crate::app::AppState;
use crate::error::{AppError, ErrorBody};
use crate::render;

const MAX_IMAGE: usize = 5 * 1024 * 1024;
const SANDBOX: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ImageQuery {
    /// The remote image, as markdown rendering signed it
    url: String,
    /// HMAC-SHA256 of the url under the server's image key, hex
    sig: String,
}

#[utoipa::path(
    get,
    path = "/image",
    operation_id = "proxy_image",
    tag = "images",
    params(ImageQuery),
    responses(
        (status = 200, description = "The image, fetched without cookies or Referer, so its host never sees the viewer", content_type = "image/*", body = Vec<u8>),
        (status = 403, description = "bad_signature: rendering did not sign this url", body = ErrorBody),
        (status = 502, description = "upstream: the image is unreachable, refused by policy, not a 200, not an image, or over 5 MiB", body = ErrorBody),
    )
)]
pub async fn image(
    State(state): State<AppState>,
    Query(query): Query<ImageQuery>,
) -> Result<Response, AppError> {
    let key = state.image_key().await?;
    if !render::signed(&key, &query.url, &query.sig) {
        return Err(AppError::BadSignature);
    }
    let refused = |reason: &str| {
        tracing::info!(url = %query.url, reason, "proxied image refused");
        AppError::Upstream
    };
    let url = state
        .images
        .check(&query.url)
        .map_err(|err| refused(&err.to_string()))?;
    let mut response = state
        .images
        .client()
        .get(url)
        .header(header::ACCEPT, "image/*")
        .send()
        .await
        .map_err(|err| refused(&crate::outbound::describe(&err)))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(refused(&format!("status {}", response.status())));
    }
    let kind = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|kind| kind.starts_with("image/"))
        .ok_or_else(|| refused("not an image"))?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_IMAGE as u64)
    {
        return Err(refused("too large"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| refused(&crate::outbound::describe(&err)))?
    {
        if body.len() + chunk.len() > MAX_IMAGE {
            return Err(refused("too large"));
        }
        body.extend_from_slice(&chunk);
    }
    let kind = HeaderValue::from_str(&kind).map_err(|_| refused("bad content type"))?;
    Ok((
        [
            (header::CONTENT_TYPE, kind),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(SANDBOX),
            ),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use axum::routing::get;
    use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
    use sqlx::PgPool;

    use super::super::testing::TestApp;
    use crate::outbound::Outbound;
    use crate::render::proxied;

    async fn host() -> SocketAddr {
        let router = Router::new()
            .route(
                "/pixel.png",
                get(|| async { ([(header::CONTENT_TYPE, "image/png")], b"\x89PNG".to_vec()) }),
            )
            .route(
                "/badge.svg",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")],
                        "<svg/>",
                    )
                }),
            )
            .route(
                "/page.html",
                get(|| async { ([(header::CONTENT_TYPE, "text/html")], "<script>") }),
            )
            .route(
                "/huge.png",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "image/png")],
                        vec![0u8; super::MAX_IMAGE + 1],
                    )
                }),
            )
            .route(
                "/gone.png",
                get(|| async {
                    (
                        StatusCode::NOT_FOUND,
                        [(header::CONTENT_TYPE, "image/png")],
                        "",
                    )
                }),
            )
            .route(
                "/cookie.png",
                get(|headers: axum::http::HeaderMap| async move {
                    let leaked = headers.contains_key(header::COOKIE)
                        || headers.contains_key(header::REFERER);
                    (
                        [(header::CONTENT_TYPE, "image/png")],
                        if leaked { "leaked" } else { "clean" },
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        addr
    }

    async fn fetch(app: &TestApp, uri: &str) -> super::super::testing::Raw {
        app.request(
            Request::get(uri)
                .header(header::COOKIE, "kibotos_session=secret")
                .header(header::REFERER, "http://kibotos.test/alice/app/issues/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    #[sqlx::test]
    async fn signed_images_load_through_the_proxy_with_their_safety_headers(db: PgPool) {
        let app = TestApp::new(db)
            .await
            .with(|state| state.images = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]));
        let key = app.state.image_key().await.unwrap();
        let addr = host().await;
        let png = fetch(&app, &proxied(&key, &format!("http://{addr}/pixel.png"))).await;
        assert_eq!(png.status, StatusCode::OK, "{}", png.text());
        assert_eq!(png.body, b"\x89PNG");
        assert_eq!(png.header(header::CONTENT_TYPE), "image/png");
        assert_eq!(png.header(header::CACHE_CONTROL), "public, max-age=86400");
        assert_eq!(png.header(header::X_CONTENT_TYPE_OPTIONS), "nosniff");
        let svg = fetch(&app, &proxied(&key, &format!("http://{addr}/badge.svg"))).await;
        assert_eq!(svg.header(header::CONTENT_TYPE), "image/svg+xml");
        assert_eq!(
            svg.header(header::CONTENT_SECURITY_POLICY),
            "default-src 'none'; style-src 'unsafe-inline'; sandbox"
        );
        let clean = fetch(&app, &proxied(&key, &format!("http://{addr}/cookie.png"))).await;
        assert_eq!(
            clean.text(),
            "clean",
            "no cookie or referer reaches the host"
        );
    }

    #[sqlx::test]
    async fn unsigned_non_image_oversize_and_private_urls_are_refused(db: PgPool) {
        let strict = TestApp::new(db).await;
        let key = strict.state.image_key().await.unwrap();
        let addr = host().await;
        let url = format!("http://{addr}/pixel.png");
        let forged = format!(
            "/api/v1/image?url={}&sig={}",
            utf8_percent_encode(&url, NON_ALPHANUMERIC),
            "0".repeat(64)
        );
        let reply = fetch(&strict, &forged).await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        assert!(reply.text().contains("bad_signature"));
        let other = proxied(&key, "http://example.com/a.png").replace("a%2Epng", "b%2Epng");
        assert_eq!(fetch(&strict, &other).await.status, StatusCode::FORBIDDEN);
        assert_eq!(
            fetch(&strict, "/api/v1/image?url=x").await.status,
            StatusCode::BAD_REQUEST
        );

        let loopback = fetch(&strict, &proxied(&key, &url)).await;
        assert_eq!(
            loopback.status,
            StatusCode::BAD_GATEWAY,
            "the strict policy refuses loopback"
        );
        assert!(loopback.text().contains("\"upstream\""));
        assert!(
            !loopback.text().contains("127.0.0.1"),
            "the message stays generic"
        );

        let app = strict
            .with(|state| state.images = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]));
        for path in ["page.html", "huge.png", "gone.png"] {
            let reply = fetch(&app, &proxied(&key, &format!("http://{addr}/{path}"))).await;
            assert_eq!(reply.status, StatusCode::BAD_GATEWAY, "{path}");
        }
    }
}
