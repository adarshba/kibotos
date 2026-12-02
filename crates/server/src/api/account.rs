use axum::extract::State;
use axum::http::StatusCode;
use axum_extra::extract::CookieJar;
use kibotos_core::{Action, validate_owner};
use kibotos_db::sessions;
use kibotos_db::users::{self, NewUser, User};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use time::OffsetDateTime;
use utoipa::ToSchema;

use super::{Json, Path, check_email, check_len, check_password};
use crate::app::{AppState, Signup};
use crate::auth::{self, Auth, ClientIp, Passwords, Session, Subject, Via};
use crate::error::{AppError, ErrorBody};

#[derive(Debug, Serialize, ToSchema)]
pub struct Meta {
    version: &'static str,
    signup: Signup,
    ssh_port: u16,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Profile {
    username: String,
    display_name: String,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SignupRequest {
    pub username: String,
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LoginRequest {
    login: String,
    password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileRequest {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PasswordRequest {
    current_password: String,
    new_password: String,
}

pub async fn create_user(
    db: &PgPool,
    passwords: &Passwords,
    request: SignupRequest,
    is_admin: bool,
) -> Result<User, AppError> {
    validate_owner(&request.username)
        .map_err(|err| AppError::invalid("username", err.to_string()))?;
    check_email(&request.email)?;
    check_password("password", &request.password)?;
    let display_name = request.display_name.unwrap_or_default();
    check_len("display_name", &display_name, 100)?;
    let password_hash = passwords.hash(request.password).await?;
    let user = users::create(
        db,
        NewUser {
            username: &request.username,
            email: &request.email,
            display_name: &display_name,
            password_hash: &password_hash,
            is_admin,
        },
    )
    .await?;
    Ok(user)
}

#[utoipa::path(
    get,
    path = "/meta",
    tag = "meta",
    responses((status = 200, description = "Server version, signup policy and the port git listens on over SSH", body = Meta))
)]
pub async fn meta(State(state): State<AppState>) -> Json<Meta> {
    Json(Meta {
        version: env!("CARGO_PKG_VERSION"),
        signup: state.signup,
        ssh_port: state.ssh_port,
    })
}

#[utoipa::path(
    post,
    path = "/auth/signup",
    tag = "auth",
    request_body = SignupRequest,
    responses(
        (status = 201, description = "Account created and signed in; sets the session cookie", body = User),
        (status = 403, description = "signup_closed, or csrf_required", body = ErrorBody),
        (status = 409, description = "username_taken or email_taken", body = ErrorBody),
        (status = 422, description = "invalid username, email, password or display_name", body = ErrorBody),
    )
)]
pub async fn signup(
    State(state): State<AppState>,
    jar: CookieJar,
    Json(request): Json<SignupRequest>,
) -> Result<(StatusCode, CookieJar, Json<User>), AppError> {
    if state.signup == Signup::Closed {
        return Err(AppError::SignupClosed);
    }
    let user = create_user(&state.db, &state.passwords, request, false).await?;
    let jar = auth::start_session(&state, jar, user.id).await?;
    Ok((StatusCode::CREATED, jar, Json(user)))
}

#[utoipa::path(
    post,
    path = "/auth/login",
    tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in with a new session; sets the session cookie", body = User),
        (status = 401, description = "bad_credentials", body = ErrorBody),
        (status = 403, description = "csrf_required", body = ErrorBody),
        (status = 422, description = "invalid login: longer than 254 characters", body = ErrorBody),
        (status = 429, description = "rate_limited, with Retry-After; failures count per client address and account", body = ErrorBody),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    current: Option<Auth>,
    Json(request): Json<LoginRequest>,
) -> Result<(CookieJar, Json<User>), AppError> {
    if request.login.chars().count() > 254 {
        return Err(AppError::invalid(
            "login",
            "login must be at most 254 characters",
        ));
    }
    let nul = request.login.contains('\0');
    let found = if nul {
        None
    } else {
        users::credentials(&state.db, &request.login).await?
    };
    let subject = match &found {
        Some(found) => Subject::Account {
            user: found.user.id,
            email: request.login.contains('@'),
        },
        None if nul => Subject::unknown(&request.login.to_lowercase()),
        None => Subject::unknown(&users::fold_login(&state.db, &request.login).await?),
    };
    let key = (ip, subject);
    state.limiter.attempt(&key)?;
    let user = found.as_ref().map(|found| found.user.id);
    let hash = found.as_ref().map(|found| found.password_hash.clone());
    let verified = state.passwords.verify(request.password, hash).await?;
    let Some(found) = found.filter(|_| verified) else {
        tracing::warn!(%ip, user, "login refused");
        return Err(AppError::BadCredentials);
    };
    state.limiter.clear(&key);
    if let Some(Auth {
        via: Via::Session { id },
        ..
    }) = current
    {
        sessions::delete(&state.db, id).await?;
    }
    sessions::purge_expired(&state.db).await?;
    let jar = auth::start_session(&state, jar, found.user.id).await?;
    Ok((jar, Json(found.user)))
}

#[utoipa::path(
    post,
    path = "/auth/logout",
    tag = "auth",
    security(("session" = [])),
    responses(
        (status = 204, description = "Session ended; clears the cookie"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "csrf_required", body = ErrorBody),
    )
)]
pub async fn logout(
    State(state): State<AppState>,
    session: Session,
    jar: CookieJar,
) -> Result<(StatusCode, CookieJar), AppError> {
    sessions::delete(&state.db, session.id).await?;
    Ok((StatusCode::NO_CONTENT, auth::end_session(jar)))
}

#[utoipa::path(
    get,
    path = "/user",
    tag = "user",
    security(("session" = []), ("token" = [])),
    responses(
        (status = 200, description = "The signed-in user", body = User),
        (status = 401, description = "unauthenticated", body = ErrorBody),
    )
)]
pub async fn me(auth: Auth) -> Json<User> {
    Json(auth.user)
}

#[utoipa::path(
    patch,
    path = "/user",
    tag = "user",
    security(("session" = [])),
    request_body = ProfileRequest,
    responses(
        (status = 200, description = "Updated user", body = User),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "csrf_required", body = ErrorBody),
        (status = 409, description = "email_taken", body = ErrorBody),
        (status = 422, description = "invalid display_name or email", body = ErrorBody),
    )
)]
pub async fn update_me(
    State(state): State<AppState>,
    session: Session,
    Json(request): Json<ProfileRequest>,
) -> Result<Json<User>, AppError> {
    if let Some(display_name) = &request.display_name {
        check_len("display_name", display_name, 100)?;
    }
    if let Some(email) = &request.email {
        check_email(email)?;
    }
    let user = users::update(
        &state.db,
        session.user.id,
        users::Profile {
            display_name: request.display_name.as_deref(),
            email: request.email.as_deref(),
        },
    )
    .await?;
    Ok(Json(user))
}

#[utoipa::path(
    put,
    path = "/user/password",
    tag = "user",
    security(("session" = [])),
    request_body = PasswordRequest,
    responses(
        (status = 204, description = "Password changed; every other session ended"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "bad_credentials (current password wrong), or csrf_required", body = ErrorBody),
        (status = 422, description = "invalid new_password", body = ErrorBody),
        (status = 429, description = "rate_limited, with Retry-After", body = ErrorBody),
    )
)]
pub async fn change_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    session: Session,
    Json(request): Json<PasswordRequest>,
) -> Result<StatusCode, AppError> {
    check_password("new_password", &request.new_password)?;
    let key = (ip, Subject::Password(session.user.id));
    state.limiter.attempt(&key)?;
    let hash = users::password_hash(&state.db, session.user.id).await?;
    if !state
        .passwords
        .verify(request.current_password, Some(hash))
        .await?
    {
        tracing::warn!(user = session.user.id, %ip, "password change refused");
        return Err(AppError::WrongPassword);
    }
    state.limiter.clear(&key);
    let hash = state.passwords.hash(request.new_password).await?;
    users::set_password(&state.db, session.user.id, &hash).await?;
    sessions::delete_others(&state.db, session.user.id, session.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/user/sessions",
    tag = "user",
    security(("session" = [])),
    responses(
        (status = 204, description = "Every session ended, this one included; clears the cookie"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "csrf_required", body = ErrorBody),
    )
)]
pub async fn end_sessions(
    State(state): State<AppState>,
    session: Session,
    jar: CookieJar,
) -> Result<(StatusCode, CookieJar), AppError> {
    sessions::delete_all(&state.db, session.user.id).await?;
    Ok((StatusCode::NO_CONTENT, auth::end_session(jar)))
}

#[utoipa::path(
    get,
    path = "/users/{username}",
    tag = "user",
    security((), ("session" = []), ("token" = [])),
    params(("username" = String, Path, description = "Username")),
    responses(
        (status = 200, description = "The user's public profile", body = Profile),
        (status = 403, description = "forbidden: the token lacks repo:read or repo:write", body = ErrorBody),
        (status = 404, description = "not_found", body = ErrorBody),
    )
)]
pub async fn profile(
    State(state): State<AppState>,
    auth: Option<Auth>,
    Path(username): Path<String>,
) -> Result<Json<Profile>, AppError> {
    if let Some(auth) = &auth {
        auth.require(Action::Read)?;
    }
    if username.contains('\0') {
        return Err(AppError::NotFound);
    }
    let user = users::find_by_username(&state.db, &username)
        .await?
        .ok_or(AppError::NotFound)?;
    Ok(Json(Profile {
        username: user.username,
        display_name: user.display_name,
        created_at: user.created_at,
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::{StatusCode, header};
    use serde_json::json;
    use sqlx::PgPool;

    use super::super::testing::{PASSWORD, TestApp, unknown};
    use crate::app::Signup;

    async fn login(app: &TestApp, login: &str, password: &str) -> super::super::testing::Reply {
        app.post("/auth/login")
            .json(json!({ "login": login, "password": password }))
            .send()
            .await
    }

    #[sqlx::test]
    async fn meta_reports_version_and_signup(db: PgPool) {
        let open = TestApp::new(db.clone()).await;
        let reply = open.get("/meta").send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.json,
            json!({ "version": env!("CARGO_PKG_VERSION"), "signup": "open", "ssh_port": 2222 })
        );
        let closed = TestApp::with_signup(db, Signup::Closed).await;
        assert_eq!(closed.get("/meta").send().await.json["signup"], "closed");
    }

    #[sqlx::test]
    async fn signup_creates_the_user_and_signs_in(db: PgPool) {
        let app = TestApp::new(db).await;
        let reply = app
            .post("/auth/signup")
            .json(json!({
                "username": "alice",
                "email": "alice@example.com",
                "password": PASSWORD,
                "display_name": "Alice",
            }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED);
        assert_eq!(reply.json["username"], "alice");
        assert_eq!(reply.json["display_name"], "Alice");
        assert_eq!(reply.json["is_admin"], false);
        assert!(reply.json.get("password_hash").is_none());

        let set = reply.set_cookie();
        for part in ["HttpOnly", "SameSite=Lax", "Path=/", "Max-Age=2592000"] {
            assert!(set.contains(part), "{set}");
        }
        assert!(!set.contains("Secure"), "{set}");
        let cookie = reply.cookie().unwrap();
        assert_eq!(cookie.len(), 43);

        let me = app.get("/user").cookie(&cookie).send().await;
        assert_eq!(me.status, StatusCode::OK);
        assert_eq!(me.json, reply.json);
    }

    #[sqlx::test]
    async fn secure_cookie_on_https(db: PgPool) {
        let app = TestApp::build(db, Signup::Open, true).await;
        let reply = app
            .post("/auth/signup")
            .json(json!({ "username": "alice", "email": "a@b", "password": PASSWORD }))
            .send()
            .await;
        assert!(
            reply.set_cookie().contains("Secure"),
            "{}",
            reply.set_cookie()
        );
    }

    #[sqlx::test]
    async fn signup_closed_is_refused(db: PgPool) {
        let app = TestApp::with_signup(db, Signup::Closed).await;
        let reply = app
            .post("/auth/signup")
            .json(json!({ "username": "alice", "email": "a@b", "password": PASSWORD }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::FORBIDDEN, "signup_closed")
        );
    }

    #[sqlx::test]
    async fn signup_conflicts(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        for (username, email, code) in [
            ("alice", "other@example.com", "username_taken"),
            ("bob", "ALICE@example.com", "email_taken"),
        ] {
            let reply = app
                .post("/auth/signup")
                .json(json!({ "username": username, "email": email, "password": PASSWORD }))
                .send()
                .await;
            assert_eq!((reply.status, reply.code()), (StatusCode::CONFLICT, code));
        }
    }

    #[sqlx::test]
    async fn signup_validation(db: PgPool) {
        let app = TestApp::new(db).await;
        let long = "x".repeat(101);
        let cases = [
            (
                json!({ "username": "Alice", "email": "a@b", "password": PASSWORD }),
                "username",
            ),
            (
                json!({ "username": "api", "email": "a@b", "password": PASSWORD }),
                "username",
            ),
            (
                json!({ "username": "../x", "email": "a@b", "password": PASSWORD }),
                "username",
            ),
            (
                json!({ "username": "alice", "email": "nope", "password": PASSWORD }),
                "email",
            ),
            (
                json!({ "username": "alice", "email": "a@b", "password": "short" }),
                "password",
            ),
            (
                json!({ "username": "alice", "email": "a@b", "password": "x".repeat(1025) }),
                "password",
            ),
            (
                json!({ "username": "alice", "email": "a@b", "password": PASSWORD, "display_name": long }),
                "display_name",
            ),
            (
                json!({ "username": "alice", "email": "a@b", "password": PASSWORD, "display_name": "a\0b" }),
                "display_name",
            ),
            (
                json!({ "username": "alice", "email": "a\0@b", "password": PASSWORD }),
                "email",
            ),
        ];
        for (body, field) in cases {
            let reply = app.post("/auth/signup").json(body.clone()).send().await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "invalid", field),
                "{body}"
            );
        }
        let reply = app
            .post("/auth/signup")
            .json(json!({ "username": "alice", "email": "a@b" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.message()),
            (StatusCode::UNPROCESSABLE_ENTITY, "missing field `password`")
        );
    }

    #[sqlx::test]
    async fn login_by_username_or_email_replaces_the_session(db: PgPool) {
        let app = TestApp::new(db).await;
        let first = app.signup("alice").await;
        for name in ["alice", "Alice@Example.com"] {
            let reply = login(&app, name, PASSWORD).await;
            assert_eq!(reply.status, StatusCode::OK, "{name}");
            assert_eq!(reply.json["username"], "alice");
            assert!(reply.cookie().is_some());
        }

        let reply = app
            .post("/auth/login")
            .cookie(&first)
            .json(json!({ "login": "alice", "password": PASSWORD }))
            .send()
            .await;
        let second = reply.cookie().unwrap();
        assert_ne!(first, second);
        let old = app.get("/user").cookie(&first).send().await;
        assert_eq!(old.status, StatusCode::UNAUTHORIZED, "old session deleted");
        let new = app.get("/user").cookie(&second).send().await;
        assert_eq!(new.status, StatusCode::OK);
    }

    #[sqlx::test]
    async fn wrong_password_and_unknown_user_look_the_same(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        let wrong = login(&app, "alice", "wrong password").await;
        let unknown = login(&app, "nobody", PASSWORD).await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
        assert_eq!(wrong.code(), "bad_credentials");
        assert_eq!(wrong.json, unknown.json);
        assert!(wrong.cookie().is_none());
    }

    #[sqlx::test]
    async fn the_eleventh_failure_is_rate_limited_until_a_success_clears_it(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        for n in 0..10 {
            let name = if n % 2 == 0 { "Alice" } else { "alice" };
            let reply = login(&app, name, "wrong password").await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "try {n}");
        }
        let limited = login(&app, "alice", PASSWORD).await;
        assert_eq!(
            (limited.status, limited.code()),
            (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
        );
        let retry: u64 = limited.headers[header::RETRY_AFTER]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=900).contains(&retry), "{retry}");

        let other = login(&app, "bob", "wrong password").await;
        assert_eq!(
            other.status,
            StatusCode::UNAUTHORIZED,
            "other logins unaffected"
        );
    }

    #[sqlx::test]
    async fn parallel_wrong_passwords_get_ten_tries_in_all(db: PgPool) {
        let app = Arc::new(TestApp::new(db).await);
        app.signup("alice").await;
        let tries: Vec<_> = (0..30)
            .map(|_| {
                let app = Arc::clone(&app);
                tokio::spawn(async move { login(&app, "alice", "wrong password").await.status })
            })
            .collect();
        let mut refused = 0;
        for attempt in tries {
            if attempt.await.unwrap() == StatusCode::UNAUTHORIZED {
                refused += 1;
            }
        }
        assert_eq!(refused, 10);
    }

    #[sqlx::test]
    async fn a_locked_username_says_nothing_about_which_emails_exist(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        for _ in 0..10 {
            login(&app, "alice", "wrong password").await;
        }
        assert_eq!(
            login(&app, "alice", "wrong password").await.status,
            StatusCode::TOO_MANY_REQUESTS
        );
        for email in ["alice@example.com", "nobody@example.com"] {
            let reply = login(&app, email, "wrong password").await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::UNAUTHORIZED, "bad_credentials"),
                "{email}"
            );
        }
    }

    #[sqlx::test]
    async fn a_nul_in_the_login_is_a_counted_bad_credential(db: PgPool) {
        let app = TestApp::new(db).await;
        for n in 0..10 {
            let reply = login(&app, "a\0b", PASSWORD).await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::UNAUTHORIZED, "bad_credentials"),
                "try {n}"
            );
        }
        assert_eq!(
            login(&app, "a\0b", PASSWORD).await.status,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[sqlx::test]
    async fn a_success_clears_the_failure_count(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        for _ in 0..9 {
            login(&app, "alice", "wrong password").await;
        }
        assert_eq!(login(&app, "alice", PASSWORD).await.status, StatusCode::OK);
        for n in 0..2 {
            let reply = login(&app, "alice", "wrong password").await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "try {n}");
        }
    }

    #[sqlx::test]
    async fn expired_sessions_are_rejected_and_purged_on_login(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        sqlx::query(
            "update sessions set created_at = now() - interval '31 days', \
             expires_at = now() - interval '1 day'",
        )
        .execute(&app.state.db)
        .await
        .unwrap();
        let reply = app.get("/user").cookie(&cookie).send().await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::UNAUTHORIZED, "unauthenticated")
        );

        login(&app, "alice", PASSWORD).await;
        let (left,): (i64,) = sqlx::query_as("select count(*) from sessions")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
        assert_eq!(left, 1);
    }

    #[sqlx::test]
    async fn logout_ends_only_this_session(db: PgPool) {
        let app = TestApp::new(db).await;
        let one = app.signup("alice").await;
        let two = login(&app, "alice", PASSWORD).await.cookie().unwrap();

        let reply = app.post("/auth/logout").cookie(&one).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(
            reply.set_cookie().contains("Max-Age=0"),
            "{}",
            reply.set_cookie()
        );
        assert_eq!(
            app.get("/user").cookie(&one).send().await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.get("/user").cookie(&two).send().await.status,
            StatusCode::OK
        );
        assert_eq!(
            app.post("/auth/logout").cookie(&one).send().await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test]
    async fn session_routes_refuse_tokens_and_anonymous(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let token = app.token(&cookie, &["repo:write"]).await;
        let calls = [
            app.post("/auth/logout"),
            app.patch("/user").json(json!({})),
            app.put("/user/password")
                .json(json!({ "current_password": PASSWORD, "new_password": "another password" })),
            app.delete("/user/sessions"),
        ];
        for call in calls {
            let reply = call.bearer(&token).send().await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::UNAUTHORIZED, "unauthenticated")
            );
        }
        for call in [
            app.post("/auth/logout"),
            app.patch("/user").json(json!({})),
            app.delete("/user/sessions"),
        ] {
            assert_eq!(call.send().await.status, StatusCode::UNAUTHORIZED);
        }
    }

    #[sqlx::test]
    async fn get_user_accepts_session_or_any_token(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let token = app.token(&cookie, &["repo:read"]).await;
        let reply = app.get("/user").bearer(&token).send().await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json["username"], "alice");

        for bad in ["kbt_nope", "nope", ""] {
            let reply = app.get("/user").bearer(bad).send().await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{bad:?}");
        }
        let reply = app
            .get("/user")
            .bearer("kbt_nope")
            .cookie(&cookie)
            .send()
            .await;
        assert_eq!(
            reply.status,
            StatusCode::UNAUTHORIZED,
            "a bad bearer never falls back"
        );
        assert_eq!(
            app.get("/user").send().await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            app.get("/user").cookie("forged").send().await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test]
    async fn update_profile(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        app.signup("bob").await;

        let reply = app
            .patch("/user")
            .cookie(&cookie)
            .json(json!({ "display_name": "Alice A." }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json["display_name"], "Alice A.");
        assert_eq!(reply.json["email"], "alice@example.com");

        let reply = app
            .patch("/user")
            .cookie(&cookie)
            .json(json!({ "email": "bob@example.com" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.code()),
            (StatusCode::CONFLICT, "email_taken")
        );

        for (body, field) in [
            (json!({ "email": "nope" }), "email"),
            (json!({ "display_name": "x".repeat(101) }), "display_name"),
            (json!({ "display_name": "a\0b" }), "display_name"),
            (json!({ "email": "a\0@b" }), "email"),
        ] {
            let reply = app.patch("/user").cookie(&cookie).json(body).send().await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, field)
            );
        }
        let me = app.get("/user").cookie(&cookie).send().await;
        assert_eq!(me.json["display_name"], "Alice A.");
        assert_eq!(me.json["email"], "alice@example.com");
    }

    #[sqlx::test]
    async fn change_password_ends_other_sessions(db: PgPool) {
        let app = TestApp::new(db).await;
        let here = app.signup("alice").await;
        let elsewhere = login(&app, "alice", PASSWORD).await.cookie().unwrap();

        let reply = app
            .put("/user/password")
            .cookie(&here)
            .json(json!({ "current_password": PASSWORD, "new_password": "a new long password" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(
            app.get("/user").cookie(&here).send().await.status,
            StatusCode::OK
        );
        assert_eq!(
            app.get("/user").cookie(&elsewhere).send().await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            login(&app, "alice", PASSWORD).await.status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            login(&app, "alice", "a new long password").await.status,
            StatusCode::OK
        );
    }

    #[sqlx::test]
    async fn change_password_refusals(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app
            .put("/user/password")
            .cookie(&cookie)
            .json(json!({ "current_password": PASSWORD, "new_password": "short" }))
            .send()
            .await;
        assert_eq!(
            (reply.status, reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "new_password")
        );

        for n in 0..10 {
            let reply = app
                .put("/user/password")
                .cookie(&cookie)
                .json(json!({ "current_password": "wrong one!", "new_password": "a new long password" }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::FORBIDDEN, "bad_credentials"),
                "try {n}"
            );
        }
        let reply = app
            .put("/user/password")
            .cookie(&cookie)
            .json(json!({ "current_password": PASSWORD, "new_password": "a new long password" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            login(&app, "alice", PASSWORD).await.status,
            StatusCode::OK,
            "a signed-in user's guesses do not lock anyone out of signing in"
        );
    }

    #[sqlx::test]
    async fn anonymous_failures_do_not_block_a_signed_in_password_change(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        for _ in 0..11 {
            login(&app, "alice", "wrong password").await;
        }
        let reply = app
            .put("/user/password")
            .cookie(&cookie)
            .json(json!({ "current_password": PASSWORD, "new_password": "a new long password" }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT, "{reply:?}");
    }

    #[sqlx::test]
    async fn spellings_of_one_account_share_its_limit(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        for (n, name) in ["alice", "alİce", "ALICE"]
            .iter()
            .cycle()
            .take(10)
            .enumerate()
        {
            let reply = login(&app, name, "wrong password").await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "try {n} as {name}");
        }
        for name in ["alice", "alİce", "ALİCE"] {
            assert_eq!(
                login(&app, name, PASSWORD).await.status,
                StatusCode::TOO_MANY_REQUESTS,
                "{name}"
            );
        }
        for (n, email) in ["alice@example.com", "alİce@EXAMPLE.com"]
            .iter()
            .cycle()
            .take(10)
            .enumerate()
        {
            let reply = login(&app, email, "wrong password").await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "try {n} as {email}");
        }
        assert_eq!(
            login(&app, "ALİCE@example.com", PASSWORD).await.status,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[sqlx::test]
    async fn spellings_of_an_unknown_login_share_a_limit_like_a_known_one(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        let mut after_ten = Vec::new();
        for (known, spellings) in [
            (true, ["alice", "alİce", "ALICE"]),
            (false, ["mia", "mİa", "MIA"]),
        ] {
            for (n, name) in spellings.iter().cycle().take(10).enumerate() {
                let reply = login(&app, name, "wrong password").await;
                assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{known} try {n}");
            }
            let mut statuses = Vec::new();
            for name in spellings {
                statuses.push(login(&app, name, PASSWORD).await.status);
            }
            after_ten.push(statuses);
        }
        assert_eq!(after_ten[0], after_ten[1], "{after_ten:?}");
        assert_eq!(after_ten[1], [StatusCode::TOO_MANY_REQUESTS; 3]);
    }

    #[sqlx::test]
    async fn logins_longer_than_an_email_are_invalid(db: PgPool) {
        let app = TestApp::new(db).await;
        let reply = login(&app, &"a".repeat(255), PASSWORD).await;
        assert_eq!(
            (reply.status, reply.code(), reply.field()),
            (StatusCode::UNPROCESSABLE_ENTITY, "invalid", "login"),
            "{reply:?}"
        );
        let reply = login(&app, &"a".repeat(254), PASSWORD).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{reply:?}");
    }

    async fn login_from(
        app: &TestApp,
        forwarded: &str,
        password: &str,
    ) -> super::super::testing::Reply {
        app.post("/auth/login")
            .header("x-forwarded-for", forwarded)
            .json(json!({ "login": "alice", "password": password }))
            .send()
            .await
    }

    #[sqlx::test]
    async fn behind_a_trusted_proxy_each_client_has_its_own_limit(db: PgPool) {
        let app = TestApp::new(db).await.with(|state| {
            state.trusted_proxies = Arc::from(["127.0.0.0/8".parse().unwrap()]);
        });
        app.signup("alice").await;
        for _ in 0..10 {
            login_from(&app, "203.0.113.9", "wrong password").await;
        }
        assert_eq!(
            login_from(&app, "198.51.100.7, 203.0.113.9", PASSWORD)
                .await
                .status,
            StatusCode::TOO_MANY_REQUESTS,
            "the rightmost untrusted address is the client"
        );
        assert_eq!(
            login_from(&app, "198.51.100.7", PASSWORD).await.status,
            StatusCode::OK
        );
    }

    #[sqlx::test]
    async fn forwarded_addresses_from_untrusted_peers_are_ignored(db: PgPool) {
        let app = TestApp::new(db).await;
        app.signup("alice").await;
        for n in 0..10 {
            login_from(&app, &format!("203.0.113.{n}"), "wrong password").await;
        }
        assert_eq!(
            login_from(&app, "198.51.100.7", PASSWORD).await.status,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[sqlx::test]
    async fn sign_out_everywhere(db: PgPool) {
        let app = TestApp::new(db).await;
        let one = app.signup("alice").await;
        let two = login(&app, "alice", PASSWORD).await.cookie().unwrap();
        let bob = app.signup("bob").await;
        let token = app.token(&one, &["repo:read"]).await;

        let reply = app.delete("/user/sessions").cookie(&one).send().await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert!(reply.set_cookie().contains("Max-Age=0"));
        for cookie in [&one, &two] {
            assert_eq!(
                app.get("/user").cookie(cookie).send().await.status,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            app.get("/user").cookie(&bob).send().await.status,
            StatusCode::OK
        );
        assert_eq!(
            app.get("/user").bearer(&token).send().await.status,
            StatusCode::OK,
            "tokens are revoked one by one, not by sign-out"
        );
    }

    #[sqlx::test]
    async fn profiles_are_public_without_email(db: PgPool) {
        let app = TestApp::new(db).await;
        let reply = app
            .post("/auth/signup")
            .json(json!({
                "username": "carol",
                "email": "carol@example.com",
                "password": PASSWORD,
                "display_name": "Carol C.",
            }))
            .send()
            .await;
        let created_at = reply.json["created_at"].clone();
        let profile = app.get("/users/carol").send().await;
        assert_eq!(profile.status, StatusCode::OK);
        assert_eq!(
            profile.json,
            json!({ "username": "carol", "display_name": "Carol C.", "created_at": created_at })
        );
        for missing in ["/users/nobody", "/users/a%00b"] {
            let reply = app.get(missing).send().await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::NOT_FOUND, "not_found"),
                "{missing}"
            );
        }
        let cookie = reply.cookie().unwrap();
        app.make_admin("carol").await;
        let admin_only = app.token(&cookie, &["admin"]).await;
        let reply = app.get("/users/carol").bearer(&admin_only).send().await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        for (call, body, field) in [
            (
                app.post("/auth/signup"),
                json!({ "username": "bob", "email": "bob@example.com", "password": PASSWORD, "displayName": "Bob" }),
                "displayName",
            ),
            (
                app.post("/auth/login"),
                json!({ "login": "alice", "pasword": PASSWORD }),
                "pasword",
            ),
            (
                app.patch("/user"),
                json!({ "display_name": "Alice", "mail": "a@example.com" }),
                "mail",
            ),
            (
                app.put("/user/password"),
                json!({ "current_password": PASSWORD, "password": "a new long password" }),
                "password",
            ),
        ] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
