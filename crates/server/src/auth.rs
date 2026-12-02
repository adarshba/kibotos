use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::extract::{ConnectInfo, FromRequestParts, OptionalFromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use axum_extra::headers::authorization::Basic;
use axum_extra::headers::{Authorization, HeaderMapExt};
use ipnet::IpNet;
use kibotos_core::{Action, Scope, permits};
use kibotos_db::repos::RepoAccess;
use kibotos_db::runners::Agent;
use kibotos_db::users::User;
use rand::RngExt;
use rand::distr::Alphanumeric;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::app::AppState;
use crate::error::AppError;

pub const COOKIE: &str = "kibotos_session";
pub const CSRF_HEADER: &str = "x-kibotos-csrf";
pub const TOKEN_PREFIX: &str = "kbt_";
pub const RUNNER_PREFIX: &str = "kbr_";
const SESSION_DAYS: i64 = 30;
const SECRET_LEN: usize = 43;
const MAX_FAILURES: usize = 10;
const FAILURE_WINDOW: Duration = Duration::from_mins(15);
const LIMITER_SWEEP_AT: usize = 10_000;

#[derive(Debug, Clone)]
pub struct Auth {
    pub user: User,
    pub via: Via,
}

#[derive(Debug, Clone)]
pub enum Via {
    Session { id: i64 },
    Token { scopes: Vec<Scope> },
    Key { id: i64 },
}

#[derive(Debug, Clone)]
pub struct Admin(pub User);

#[derive(Debug, Clone)]
pub struct Runner(pub Agent);

#[derive(Debug, Clone)]
pub struct Session {
    pub id: i64,
    pub user: User,
}

#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub IpAddr);

impl Auth {
    pub fn require(&self, action: Action) -> Result<(), AppError> {
        let allowed = match &self.via {
            Via::Session { .. } | Via::Key { .. } => true,
            Via::Token { scopes, .. } => scopes.iter().any(|scope| scope.covers(action)),
        };
        if allowed {
            Ok(())
        } else {
            Err(AppError::Forbidden)
        }
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, credential) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| credential.trim())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(2 * bytes.len()), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

pub fn digest(secret: &str) -> Vec<u8> {
    Sha256::digest(secret.as_bytes()).to_vec()
}

pub fn secret() -> String {
    UnwrapErr(SysRng)
        .sample_iter(Alphanumeric)
        .take(SECRET_LEN)
        .map(char::from)
        .collect()
}

pub async fn authenticate(headers: &HeaderMap, state: &AppState) -> Result<Option<Auth>, AppError> {
    if headers.contains_key(header::AUTHORIZATION) {
        let Some(token) = bearer(headers).filter(|token| token.starts_with(TOKEN_PREFIX)) else {
            return Ok(None);
        };
        let found = kibotos_db::tokens::find(&state.db, &digest(token)).await?;
        return Ok(found.map(|bearer| Auth {
            user: bearer.user,
            via: Via::Token {
                scopes: bearer.scopes,
            },
        }));
    }
    let jar = CookieJar::from_headers(headers);
    let Some(cookie) = jar.get(COOKIE) else {
        return Ok(None);
    };
    let found = kibotos_db::sessions::find(&state.db, &digest(cookie.value())).await?;
    Ok(found.map(|session| Auth {
        user: session.user,
        via: Via::Session { id: session.id },
    }))
}

pub async fn basic(headers: &HeaderMap, state: &AppState) -> Result<Option<Auth>, AppError> {
    if !headers.contains_key(header::AUTHORIZATION) {
        return Ok(None);
    }
    let Ok(Some(Authorization(basic))) = headers.typed_try_get::<Authorization<Basic>>() else {
        tracing::warn!("git request refused: Authorization is not Basic");
        return Err(AppError::Unauthenticated);
    };
    let username = basic.username();
    if !basic.password().starts_with(TOKEN_PREFIX) {
        tracing::warn!(
            username,
            "git request refused: password is not an access token"
        );
        return Err(AppError::Unauthenticated);
    }
    let Some(bearer) = kibotos_db::tokens::find(&state.db, &digest(basic.password())).await? else {
        tracing::warn!(username, "git request refused: token unknown or expired");
        return Err(AppError::Unauthenticated);
    };
    if bearer.user.username != username {
        tracing::warn!(
            username,
            token = bearer.id,
            "git request refused: token belongs to another user"
        );
        return Err(AppError::Unauthenticated);
    }
    Ok(Some(Auth {
        user: bearer.user,
        via: Via::Token {
            scopes: bearer.scopes,
        },
    }))
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        authenticate(&parts.headers, state)
            .await?
            .ok_or(AppError::Unauthenticated)
    }
}

impl OptionalFromRequestParts<AppState> for Auth {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Option<Self>, AppError> {
        authenticate(&parts.headers, state).await
    }
}

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let ConnectInfo(peer) = ConnectInfo::<SocketAddr>::from_request_parts(parts, state)
            .await
            .map_err(AppError::internal)?;
        Ok(Self(client(
            peer.ip(),
            &parts.headers,
            &state.trusted_proxies,
        )))
    }
}

fn client(peer: IpAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let trusts = |ip: &IpAddr| trusted.iter().any(|net| net.contains(ip));
    if !trusts(&peer) {
        return peer;
    }
    let hops: Vec<&str> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .collect();
    let mut found = peer;
    for hop in hops.into_iter().rev() {
        let Some(ip) = hop
            .parse::<IpAddr>()
            .ok()
            .or_else(|| hop.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
        else {
            break;
        };
        found = ip;
        if !trusts(&ip) {
            break;
        }
    }
    found
}

impl FromRequestParts<AppState> for Session {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        match authenticate(&parts.headers, state).await? {
            Some(Auth {
                user,
                via: Via::Session { id },
            }) => Ok(Session { id, user }),
            _ => Err(AppError::Unauthenticated),
        }
    }
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let auth = authenticate(&parts.headers, state)
            .await?
            .ok_or(AppError::Unauthenticated)?;
        let scoped = match &auth.via {
            Via::Session { .. } | Via::Key { .. } => true,
            Via::Token { scopes } => scopes.contains(&Scope::Admin),
        };
        if auth.user.is_admin && scoped {
            Ok(Admin(auth.user))
        } else {
            Err(AppError::Forbidden)
        }
    }
}

impl FromRequestParts<AppState> for Runner {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let Some(token) = bearer(&parts.headers).filter(|token| token.starts_with(RUNNER_PREFIX))
        else {
            return Err(AppError::Unauthenticated);
        };
        let Some(agent) = kibotos_db::runners::authenticate(&state.db, &digest(token)).await?
        else {
            tracing::warn!("runner request refused: unknown runner token");
            return Err(AppError::Unauthenticated);
        };
        Ok(Runner(agent))
    }
}

pub fn runner_token() -> String {
    format!("{RUNNER_PREFIX}{}", secret())
}

pub async fn csrf(req: Request, next: Next) -> Response {
    let safe = matches!(*req.method(), Method::GET | Method::HEAD);
    let marked = req
        .headers()
        .get(CSRF_HEADER)
        .is_some_and(|value| value == "1");
    if safe || marked || bearer(req.headers()).is_some() {
        next.run(req).await
    } else {
        AppError::CsrfRequired.into_response()
    }
}

pub async fn repo(
    state: &AppState,
    auth: Option<&Auth>,
    owner: &str,
    name: &str,
    action: Action,
) -> Result<RepoAccess, AppError> {
    if owner.contains('\0') || name.contains('\0') {
        return Err(AppError::NotFound);
    }
    let viewer = auth.map(|auth| auth.user.id);
    let access = kibotos_db::repos::find(&state.db, owner, name, viewer)
        .await?
        .ok_or(AppError::NotFound)?;
    if !permits(access.repo.visibility, access.role, Action::Read) {
        return Err(AppError::NotFound);
    }
    if !permits(access.repo.visibility, access.role, action) {
        return Err(AppError::Forbidden);
    }
    if let Some(auth) = auth {
        auth.require(action)?;
    }
    Ok(access)
}

pub async fn start_session(
    state: &AppState,
    jar: CookieJar,
    user_id: i64,
) -> Result<CookieJar, AppError> {
    let secret = secret();
    let max_age = time::Duration::days(SESSION_DAYS);
    let expires_at = time::OffsetDateTime::now_utc() + max_age;
    kibotos_db::sessions::create(&state.db, user_id, &digest(&secret), expires_at).await?;
    let cookie = Cookie::build((COOKIE, secret))
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .max_age(max_age)
        .secure(state.secure_cookies);
    Ok(jar.add(cookie))
}

pub fn end_session(jar: CookieJar) -> CookieJar {
    jar.remove(Cookie::build(COOKIE).path("/"))
}

static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(secret().as_bytes())
        .expect("hashing a random password")
        .to_string()
});

pub struct Passwords {
    permits: Semaphore,
}

impl Passwords {
    pub fn new() -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        Self {
            permits: Semaphore::new(cpus),
        }
    }

    pub async fn hash(&self, password: String) -> Result<String, AppError> {
        let _permit = self.permits.acquire().await.map_err(AppError::internal)?;
        tokio::task::spawn_blocking(move || {
            Argon2::default()
                .hash_password(password.as_bytes())
                .map(|hash| hash.to_string())
                .map_err(|err| AppError::internal(err.to_string()))
        })
        .await?
    }

    pub async fn verify(&self, password: String, hash: Option<String>) -> Result<bool, AppError> {
        let _permit = self.permits.acquire().await.map_err(AppError::internal)?;
        tokio::task::spawn_blocking(move || {
            let known = hash.is_some();
            let hash = hash.unwrap_or_else(|| DUMMY_HASH.clone());
            let parsed =
                PasswordHash::new(&hash).map_err(|err| AppError::internal(err.to_string()))?;
            let matches = Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok();
            Ok(known && matches)
        })
        .await?
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    Account { user: i64, email: bool },
    Unknown([u8; 32]),
    Password(i64),
}

impl Subject {
    pub fn unknown(folded: &str) -> Self {
        Self::Unknown(Sha256::digest(folded.as_bytes()).into())
    }
}

pub type LimitKey = (IpAddr, Subject);

#[derive(Default)]
pub struct Limiter {
    failures: Mutex<HashMap<LimitKey, VecDeque<Instant>>>,
}

impl Limiter {
    pub fn attempt(&self, key: &LimitKey) -> Result<(), AppError> {
        self.attempt_at(key, Instant::now())
    }

    pub fn clear(&self, key: &LimitKey) {
        self.lock().remove(key);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<LimitKey, VecDeque<Instant>>> {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn attempt_at(&self, key: &LimitKey, now: Instant) -> Result<(), AppError> {
        let mut failures = self.lock();
        if failures.len() >= LIMITER_SWEEP_AT && !failures.contains_key(key) {
            make_room(&mut failures, now);
        }
        let times = failures.entry(key.clone()).or_default();
        prune(times, now);
        if let Some(&oldest) = times.front()
            && times.len() >= MAX_FAILURES
        {
            return Err(AppError::RateLimited {
                retry_after: (oldest + FAILURE_WINDOW)
                    .saturating_duration_since(now)
                    .as_secs()
                    .max(1),
            });
        }
        times.push_back(now);
        Ok(())
    }
}

fn make_room(failures: &mut HashMap<LimitKey, VecDeque<Instant>>, now: Instant) {
    failures.retain(|_, times| {
        prune(times, now);
        !times.is_empty()
    });
    if failures.len() < LIMITER_SWEEP_AT {
        return;
    }
    let mut held: HashMap<IpAddr, usize> = HashMap::new();
    for (ip, _) in failures.keys() {
        *held.entry(*ip).or_default() += 1;
    }
    let Some((&heaviest, _)) = held.iter().max_by_key(|&(_, count)| count) else {
        return;
    };
    let victim = failures
        .iter()
        .filter(|((ip, _), _)| *ip == heaviest)
        .min_by_key(|(_, times)| (times.len() >= MAX_FAILURES, times.back().copied()))
        .map(|(victim, _)| victim.clone());
    if let Some(victim) = victim {
        failures.remove(&victim);
    }
}

fn prune(times: &mut VecDeque<Instant>, now: Instant) {
    while times
        .front()
        .is_some_and(|&at| now.saturating_duration_since(at) >= FAILURE_WINDOW)
    {
        times.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn key(login: &str) -> LimitKey {
        (IpAddr::V4(Ipv4Addr::LOCALHOST), Subject::unknown(login))
    }

    #[test]
    fn secrets_are_43_alphanumerics_and_differ() {
        let one = secret();
        assert_eq!(one.len(), 43);
        assert!(one.chars().all(|c| c.is_ascii_alphanumeric()), "{one}");
        assert_ne!(one, secret());
    }

    #[test]
    fn digest_is_sha256() {
        let abc = digest("abc");
        assert_eq!(abc.len(), 32);
        assert_eq!(abc[..4], [0xba, 0x78, 0x16, 0xbf]);
        assert_eq!(abc[28..], [0xf2, 0x00, 0x15, 0xad]);
    }

    #[tokio::test]
    async fn passwords_verify_only_their_own_hash() {
        let passwords = Passwords::new();
        let hash = passwords.hash("correct horse".into()).await.unwrap();
        assert!(hash.starts_with("$argon2id$"), "{hash}");
        assert!(
            passwords
                .verify("correct horse".into(), Some(hash.clone()))
                .await
                .unwrap()
        );
        assert!(
            !passwords
                .verify("wrong horse".into(), Some(hash))
                .await
                .unwrap()
        );
        assert!(!passwords.verify("anything".into(), None).await.unwrap());
    }

    #[test]
    fn ten_attempts_lock_the_key_until_the_window_passes() {
        let limiter = Limiter::default();
        let start = Instant::now();
        for n in 0..MAX_FAILURES {
            let at = start + Duration::from_secs(n as u64);
            assert!(limiter.attempt_at(&key("alice"), at).is_ok(), "try {n}");
        }
        let later = start + Duration::from_secs(60);
        assert!(matches!(
            limiter.attempt_at(&key("alice"), later),
            Err(AppError::RateLimited { retry_after: 840 })
        ));
        assert!(limiter.attempt_at(&key("bob"), later).is_ok());
        assert!(
            limiter
                .attempt_at(&key("alice"), start + FAILURE_WINDOW)
                .is_ok()
        );
    }

    #[test]
    fn attempts_still_in_flight_count_against_the_limit() {
        let limiter = Limiter::default();
        let admitted = (0..4 * MAX_FAILURES)
            .filter(|_| limiter.attempt(&key("alice")).is_ok())
            .count();
        assert_eq!(admitted, MAX_FAILURES);
    }

    #[test]
    fn clear_forgets_failures() {
        let limiter = Limiter::default();
        for _ in 0..MAX_FAILURES {
            limiter.attempt(&key("alice")).unwrap();
        }
        assert!(limiter.attempt(&key("alice")).is_err());
        limiter.clear(&key("alice"));
        assert!(limiter.attempt(&key("alice")).is_ok());
    }

    #[test]
    fn sweep_drops_stale_keys() {
        let limiter = Limiter::default();
        let start = Instant::now();
        for n in 0..LIMITER_SWEEP_AT {
            limiter.attempt_at(&key(&n.to_string()), start).unwrap();
        }
        limiter
            .attempt_at(&key("fresh"), start + FAILURE_WINDOW)
            .unwrap();
        assert_eq!(limiter.lock().len(), 1);
    }

    fn key_from(ip: Ipv4Addr, login: &str) -> LimitKey {
        (IpAddr::V4(ip), Subject::unknown(login))
    }

    fn fill(limiter: &Limiter, ip: Ipv4Addr, count: usize, start: Instant) {
        for n in 0..count {
            let at = start + Duration::from_millis(n as u64);
            limiter
                .attempt_at(&key_from(ip, &n.to_string()), at)
                .unwrap();
        }
    }

    #[test]
    fn a_full_limiter_evicts_the_heaviest_addresss_stalest_key_to_admit_a_new_one() {
        let limiter = Limiter::default();
        let start = Instant::now();
        let other = Ipv4Addr::new(192, 0, 2, 7);
        limiter
            .attempt_at(&key_from(other, "quiet"), start)
            .unwrap();
        fill(&limiter, Ipv4Addr::LOCALHOST, LIMITER_SWEEP_AT - 1, start);
        let later = start + Duration::from_secs(60);
        limiter.attempt_at(&key("fresh"), later).unwrap();
        let failures = limiter.lock();
        assert_eq!(failures.len(), LIMITER_SWEEP_AT);
        assert!(failures.contains_key(&key("fresh")));
        assert!(!failures.contains_key(&key("0")));
        assert!(failures.contains_key(&key("1")));
        assert!(failures.contains_key(&key_from(other, "quiet")));
    }

    #[test]
    fn one_address_flooding_new_logins_cannot_clear_its_own_lockout() {
        let limiter = Limiter::default();
        let start = Instant::now();
        for _ in 0..MAX_FAILURES {
            limiter.attempt_at(&key("bob"), start).unwrap();
        }
        assert!(limiter.attempt_at(&key("bob"), start).is_err());
        let flood = start + Duration::from_secs(1);
        fill(&limiter, Ipv4Addr::LOCALHOST, 2 * LIMITER_SWEEP_AT, flood);
        assert!(
            limiter
                .attempt_at(&key("bob"), flood + Duration::from_mins(1))
                .is_err()
        );
    }

    #[test]
    fn one_address_flooding_cannot_clear_another_addresss_lockout() {
        let limiter = Limiter::default();
        let start = Instant::now();
        let victim = Ipv4Addr::new(192, 0, 2, 7);
        for _ in 0..MAX_FAILURES {
            limiter.attempt_at(&key_from(victim, "bob"), start).unwrap();
        }
        fill(&limiter, Ipv4Addr::LOCALHOST, 2 * LIMITER_SWEEP_AT, start);
        assert!(
            limiter
                .attempt_at(&key_from(victim, "bob"), start + Duration::from_mins(1))
                .is_err()
        );
    }

    #[test]
    fn the_client_is_the_rightmost_address_no_trusted_proxy_vouches_for() {
        let trusted: Vec<IpNet> = vec!["10.0.0.0/8".parse().unwrap()];
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let forwarded = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-forwarded-for", value.parse().unwrap());
            headers
        };
        let none = HeaderMap::new();
        for (peer, headers, expected) in [
            ("203.0.113.9", forwarded("198.51.100.7"), "203.0.113.9"),
            ("10.0.0.2", none.clone(), "10.0.0.2"),
            ("10.0.0.2", forwarded("198.51.100.7"), "198.51.100.7"),
            (
                "10.0.0.2",
                forwarded("192.0.2.1, 198.51.100.7, 10.0.0.3"),
                "198.51.100.7",
            ),
            ("10.0.0.2", forwarded("10.0.0.4, 10.0.0.3"), "10.0.0.4"),
            (
                "10.0.0.2",
                forwarded("192.0.2.1, junk, 10.0.0.3"),
                "10.0.0.3",
            ),
            ("10.0.0.2", forwarded("[2001:db8::1]:443"), "2001:db8::1"),
        ] {
            assert_eq!(
                client(ip(peer), &headers, &trusted),
                ip(expected),
                "{peer} {headers:?}"
            );
        }
    }
}
