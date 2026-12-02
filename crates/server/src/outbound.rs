use std::error::Error as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use ipnet::IpNet;
use kibotos_core::outbound::refusal;
use reqwest::dns::{Name, Resolve, Resolving};
use reqwest::redirect::Policy;
use reqwest::{Client, Url};
use thiserror::Error;

const CONNECT: Duration = Duration::from_secs(5);
const TOTAL: Duration = Duration::from_secs(10);
pub const MAX_URL: usize = 2048;

#[derive(Debug, Error)]
pub enum Refusal {
    #[error("url must be at most {MAX_URL} characters")]
    TooLong,
    #[error("url is not a valid URL")]
    Malformed,
    #[error("url must start with http:// or https://")]
    Scheme,
    #[error("url must not hold a user name or password")]
    UserInfo,
    #[error("url points at {ip}, {kind} address")]
    Address { ip: IpAddr, kind: &'static str },
    #[error("{host} has no addresses")]
    Unresolved { host: String },
    #[error("{host} resolves to an address that is not allowed")]
    Resolved { host: String },
}

#[derive(Clone)]
pub struct Outbound {
    client: Client,
    allow: Arc<[IpNet]>,
}

struct Guard {
    allow: Arc<[IpNet]>,
}

impl Resolve for Guard {
    fn resolve(&self, name: Name) -> Resolving {
        let allow = self.allow.clone();
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if found.is_empty() {
                return Err(Refusal::Unresolved { host }.into());
            }
            if let Some((ip, kind)) = found
                .iter()
                .find_map(|addr| refusal(addr.ip(), &allow).map(|kind| (addr.ip(), kind)))
            {
                tracing::info!(host, %ip, kind, "outbound request refused");
                return Err(Refusal::Resolved { host }.into());
            }
            let addrs: reqwest::dns::Addrs = Box::new(found.into_iter());
            Ok(addrs)
        })
    }
}

impl Outbound {
    pub fn new(allow: impl Into<Arc<[IpNet]>>) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let allow: Arc<[IpNet]> = allow.into();
        let client = Client::builder()
            .dns_resolver(Guard {
                allow: allow.clone(),
            })
            .redirect(Policy::none())
            .referer(false)
            .no_proxy()
            .connect_timeout(CONNECT)
            .timeout(TOTAL)
            .user_agent("kibotos-hookshot")
            .build()
            .expect("the outbound HTTP client builds from fixed settings");
        Self { client, allow }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn check(&self, url: &str) -> Result<Url, Refusal> {
        if url.len() > MAX_URL {
            return Err(Refusal::TooLong);
        }
        let parsed = Url::parse(url).map_err(|_| Refusal::Malformed)?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(Refusal::Scheme);
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(Refusal::UserInfo);
        }
        let host = parsed.host_str().ok_or(Refusal::Malformed)?;
        let literal = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        if let Ok(ip) = literal.parse::<IpAddr>()
            && let Some(kind) = refusal(ip, &self.allow)
        {
            return Err(Refusal::Address { ip, kind });
        }
        Ok(parsed)
    }
}

pub fn describe(err: &reqwest::Error) -> String {
    let mut source: Option<&(dyn std::error::Error + 'static)> = err.source();
    let mut deepest = None;
    while let Some(inner) = source {
        if let Some(refused) = inner.downcast_ref::<Refusal>() {
            return format!("refused: {refused}");
        }
        deepest = Some(inner);
        source = inner.source();
    }
    if err.is_timeout() {
        "timed out".to_owned()
    } else if err.is_connect() {
        "could not connect".to_owned()
    } else {
        deepest.map_or_else(|| "the request failed".to_owned(), ToString::to_string)
    }
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::routing::get;

    use super::*;

    fn strict() -> Outbound {
        Outbound::new(Vec::new())
    }

    #[test]
    fn check_refuses_bad_schemes_userinfo_length_and_private_literals() {
        let outbound = strict();
        for (url, want) in [
            (
                "ftp://example.com/",
                "url must start with http:// or https://",
            ),
            (
                "file:///etc/passwd",
                "url must start with http:// or https://",
            ),
            ("not a url", "url is not a valid URL"),
            (
                "https://user:pw@example.com/",
                "url must not hold a user name or password",
            ),
            (
                "https://user@example.com/",
                "url must not hold a user name or password",
            ),
            (
                "http://127.0.0.2:38151/",
                "url points at 127.0.0.2, a loopback address",
            ),
            (
                "http://2130706433/",
                "url points at 127.0.0.1, a loopback address",
            ),
            (
                "http://[::ffff:10.0.0.1]/",
                "url points at ::ffff:10.0.0.1, a private address",
            ),
            (
                "http://169.254.169.254/latest",
                "url points at 169.254.169.254, a link-local address",
            ),
        ] {
            assert_eq!(outbound.check(url).unwrap_err().to_string(), want, "{url}");
        }
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL));
        assert!(matches!(outbound.check(&long), Err(Refusal::TooLong)));
        assert!(outbound.check("https://example.com/hook?x=1").is_ok());
        assert!(outbound.check("http://8.8.8.8/").is_ok());
    }

    #[test]
    fn the_allow_list_admits_its_literals() {
        let outbound = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]);
        assert!(outbound.check("http://127.0.0.1:38150/").is_ok());
        assert!(outbound.check("http://127.0.0.2:38150/").is_err());
    }

    async fn serve(router: Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        addr
    }

    #[tokio::test]
    async fn a_name_that_resolves_to_a_refused_address_is_never_connected() {
        let addr = serve(Router::new().route("/", get(|| async { "reached" }))).await;
        let err = strict()
            .client()
            .get(format!("http://localhost:{}/", addr.port()))
            .send()
            .await
            .unwrap_err();
        assert_eq!(
            describe(&err),
            "refused: localhost resolves to an address that is not allowed",
            "the address a name resolves to stays in the server log"
        );

        let allowed = Outbound::new(vec![
            "127.0.0.0/8".parse().unwrap(),
            "::1/128".parse().unwrap(),
        ]);
        let reply = allowed
            .client()
            .get(format!("http://localhost:{}/", addr.port()))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.text().await.unwrap(), "reached");
    }

    #[tokio::test]
    async fn redirects_are_not_followed() {
        let target = serve(Router::new().route("/", get(|| async { "followed" }))).await;
        let addr = serve(Router::new().route(
            "/",
            get(move || async move {
                (
                    axum::http::StatusCode::FOUND,
                    [(axum::http::header::LOCATION, format!("http://{target}/"))],
                )
            }),
        ))
        .await;
        let outbound = Outbound::new(vec!["127.0.0.1/32".parse().unwrap()]);
        let reply = outbound
            .client()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), reqwest::StatusCode::FOUND);
    }
}
