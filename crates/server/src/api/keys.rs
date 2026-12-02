use axum::extract::State;
use axum::http::StatusCode;
use kibotos_db::ssh_keys::{self, NewKey, SshKey};
use serde::Deserialize;
use ssh_key::public::KeyData;
use ssh_key::{HashAlg, PublicKey};
use utoipa::ToSchema;

use super::{Json, Path, check_required};
use crate::app::AppState;
use crate::auth::Session;
use crate::error::{AppError, ErrorBody};

const MIN_RSA_BITS: usize = 2048;
const MAX_TITLE: usize = 100;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyRequest {
    key: String,
    #[serde(default)]
    title: Option<String>,
}

fn key_error(code: &'static str, message: &str) -> AppError {
    AppError::Invalid {
        code,
        field: "key",
        message: message.to_owned(),
    }
}

fn parse(text: &str) -> Result<PublicKey, AppError> {
    let key = PublicKey::from_openssh(text.trim())
        .map_err(|_| key_error("invalid_key", "key is not an OpenSSH public key"))?;
    match key.key_data() {
        KeyData::Ed25519(_)
        | KeyData::Ecdsa(_)
        | KeyData::SkEd25519(_)
        | KeyData::SkEcdsaSha2NistP256(_) => Ok(key),
        KeyData::Rsa(rsa) if rsa_bits(&rsa.n) >= MIN_RSA_BITS => Ok(key),
        KeyData::Rsa(_) => Err(key_error("weak_key", "RSA keys need at least 2048 bits")),
        KeyData::Dsa(_) => Err(key_error("weak_key", "DSA keys are not accepted")),
        _ => Err(key_error("invalid_key", "this key type is not supported")),
    }
}

pub(super) struct Prepared {
    pub title: String,
    pub public_key: String,
    pub fingerprint: String,
}

pub(super) fn prepare(text: &str, title: Option<String>) -> Result<Prepared, AppError> {
    let mut key = parse(text)?;
    let title = match title {
        Some(title) => title.trim().to_owned(),
        None if !key.comment().trim().is_empty() => {
            key.comment().trim().chars().take(MAX_TITLE).collect()
        }
        None => key.algorithm().as_str().to_owned(),
    };
    check_required("title", &title, MAX_TITLE)?;
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    key.set_comment("");
    let public_key = key.to_openssh().map_err(AppError::internal)?;
    Ok(Prepared {
        title,
        public_key: public_key.trim_end().to_owned(),
        fingerprint,
    })
}

fn rsa_bits(modulus: &ssh_key::Mpint) -> usize {
    modulus
        .as_positive_bytes()
        .and_then(|bytes| {
            let first = bytes.first()?;
            Some(bytes.len() * 8 - first.leading_zeros() as usize)
        })
        .unwrap_or(0)
}

#[utoipa::path(
    get,
    path = "/user/keys",
    operation_id = "list_keys",
    tag = "user",
    security(("session" = [])),
    responses(
        (status = 200, description = "Your SSH keys, newest first", body = Vec<SshKey>),
        (status = 401, description = "unauthenticated", body = ErrorBody),
    )
)]
pub async fn list(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Vec<SshKey>>, AppError> {
    Ok(Json(ssh_keys::list(&state.db, session.user.id).await?))
}

#[utoipa::path(
    post,
    path = "/user/keys",
    operation_id = "create_key",
    tag = "user",
    security(("session" = [])),
    request_body = KeyRequest,
    responses(
        (status = 201, description = "Key added; title defaults to the key comment, then its type", body = SshKey),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "csrf_required", body = ErrorBody),
        (status = 409, description = "key_taken: the key belongs to an account already", body = ErrorBody),
        (status = 422, description = "invalid_key, weak_key (DSA, RSA under 2048 bits), or invalid title", body = ErrorBody),
    )
)]
pub async fn create(
    State(state): State<AppState>,
    session: Session,
    Json(request): Json<KeyRequest>,
) -> Result<(StatusCode, Json<SshKey>), AppError> {
    let key = prepare(&request.key, request.title)?;
    let created = ssh_keys::create(
        &state.db,
        NewKey {
            user_id: session.user.id,
            title: &key.title,
            public_key: &key.public_key,
            fingerprint: &key.fingerprint,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(created)))
}

#[utoipa::path(
    delete,
    path = "/user/keys/{id}",
    operation_id = "delete_key",
    tag = "user",
    security(("session" = [])),
    params(("id" = i64, Path, description = "Key id")),
    responses(
        (status = 204, description = "Key removed"),
        (status = 401, description = "unauthenticated", body = ErrorBody),
        (status = 403, description = "csrf_required", body = ErrorBody),
        (status = 404, description = "not_found, also for another user's key", body = ErrorBody),
    )
)]
pub async fn delete(
    State(state): State<AppState>,
    session: Session,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    if ssh_keys::delete(&state.db, session.user.id, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use axum::http::StatusCode;
    use serde_json::json;
    use sqlx::PgPool;

    use super::super::testing::{TestApp, unknown};

    pub(in crate::api) const ED25519: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBc6eDQylotwkV1iLrU60ajG+AdtiThOfSaxKQycpIdP alice@laptop";
    pub(in crate::api) const ED25519_FINGERPRINT: &str =
        "SHA256:cxVb3c5epIlKZGhPgfBFqWTT43Lktp9pMrHq3Cbetlc";
    const ECDSA: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBBHPGzZ/O5CRKDnxyiu8YOfrttp0TTP8VlKp/+I5Mja6Lrj2KtXkjBUEXkkX8c8wFVGlLA1DEX/maKriKvSh3NQ=";
    const SK_ED25519: &str = "sk-ssh-ed25519@openssh.com AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29tAAAAIM3RdQLgqIeT1ygcKF6BHzJxcQdbHdT1Z8fQTyreEUnqAAAABHNzaDo= yubikey";
    const RSA_2048: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQC56NKK6MUIkxmkl8RzPqPZmWdnl2yymi9ZKBpgGgtQZpaQDYa/lMp07B9PZfkQeH0kGzH08j3F+Q1ipRo7AXKtIvF1lA4/b7hjxEUqN2nG0/YuuzFzXcFg5EWqS1xHrS1SjP/rE37+dT6g3zsR1c0UIEs1fOZSAex5C69rFAb6LAtEdcgQ4o2fyZ5QYuoJuBd8EMNiy5gNUiY2EK5kaOa0guwi6Pcs6DFKyH0ldQ2++8nPNRakInfnbKx5wOp1CtK/S2zymBmdO3+Z60jf6lUNxfu6AIoFbGoi6rHMDJYgDFGueXBjL3BbNAHnmT4lp2Kqa8TlHjV8c9IDMSuU7ZmZ rsa2048";
    const RSA_1024: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQDNXGHlWW8PgGhpyo92urWyHM6LrQdyl8dQaWw3OsyFePEMzIDz5KIDyHoPUYfFnG5dKmrWLaJshfoT53SqV4Nnx/o8O5dhxoQEI9Z249EWrs3qWehqlWlo6Rqj+rT+RiLEU3In+HJb00LnhQSGDqsDJb+GNSYKVNV1UqkyvjHGyQ== rsa1024";
    const DSA: &str = "ssh-dss AAAAB3NzaC1kc3MAAACBAPGq80WNo3Wm7ytv7lPvXpQLetmX+c7+GdikiGQDB7LKffe4eamcexdbeFrPIgRWxcWywQOBSFAwHN3m2AptfdGnHabbQ05kRisudd5mkhTXLsYXjz8Hev7XlCgM9hAPi7QSOD4JGnuQP3a0M7r7VONGfW5+X0UlnIOoFqDpJ8i9AAAAFQC4gnj7JsrENV6Ge010FzkUX6GbTwAAAAEDAAAAgQDxqvNFjaN1pu8rb+5T716UC3rZl/nO/hnYpIhkAweyyn33uHmpnHsXW3hazyIEVsXFssEDgUhQMBzd5tgKbX3Rpx2m20NOZEYrLnXeZpIU1y7GF48/B3r+15QoDPYQD4u0Ejg+CRp7kD92tDO6+1TjRn1ufl9FJZyDqBag6SfIuA== old@box";

    #[sqlx::test]
    async fn add_list_and_store_without_comment(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let reply = app
            .post("/user/keys")
            .cookie(&cookie)
            .json(json!({ "key": format!("  {ED25519}\n") }))
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::CREATED, "{reply:?}");
        assert_eq!(reply.json["title"], "alice@laptop");
        assert_eq!(reply.json["algorithm"], "ssh-ed25519");
        assert_eq!(reply.json["fingerprint"], ED25519_FINGERPRINT);

        let listed = app.get("/user/keys").cookie(&cookie).send().await;
        assert_eq!(listed.status, StatusCode::OK);
        assert_eq!(listed.json, json!([reply.json]));

        let (stored,): (String,) = sqlx::query_as("select public_key from ssh_keys")
            .fetch_one(&app.state.db)
            .await
            .unwrap();
        assert_eq!(Some(stored.as_str()), ED25519.strip_suffix(" alice@laptop"));
    }

    #[sqlx::test]
    async fn accepts_modern_and_long_rsa_keys(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        for (key, title, algorithm) in [
            (ECDSA, "ecdsa-sha2-nistp256", "ecdsa-sha2-nistp256"),
            (SK_ED25519, "yubikey", "sk-ssh-ed25519@openssh.com"),
            (RSA_2048, "work", "ssh-rsa"),
        ] {
            let mut body = json!({ "key": key });
            if title == "work" {
                body["title"] = json!("work");
            }
            let reply = app
                .post("/user/keys")
                .cookie(&cookie)
                .json(body)
                .send()
                .await;
            assert_eq!(reply.status, StatusCode::CREATED, "{key}: {reply:?}");
            assert_eq!(reply.json["title"], title, "{key}");
            assert_eq!(reply.json["algorithm"], algorithm, "{key}");
        }
    }

    #[sqlx::test]
    async fn refuses_weak_and_malformed_keys(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let cases = [
            (DSA.to_owned(), "weak_key", "key"),
            (RSA_1024.to_owned(), "weak_key", "key"),
            ("not a key".to_owned(), "invalid_key", "key"),
            (String::new(), "invalid_key", "key"),
            (
                ED25519.replacen("AAAAC3", "AAAAB3", 1),
                "invalid_key",
                "key",
            ),
            (
                ED25519.replacen("ssh-ed25519", "ssh-rsa", 1),
                "invalid_key",
                "key",
            ),
        ];
        for (key, code, field) in cases {
            let reply = app
                .post("/user/keys")
                .cookie(&cookie)
                .json(json!({ "key": key }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code(), reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, code, field),
                "{key}"
            );
        }
        for title in ["", " ", "a\0b", &"x".repeat(101)] {
            let reply = app
                .post("/user/keys")
                .cookie(&cookie)
                .json(json!({ "key": ED25519, "title": title }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.field()),
                (StatusCode::UNPROCESSABLE_ENTITY, "title"),
                "{title:?}"
            );
        }
        let listed = app.get("/user/keys").cookie(&cookie).send().await;
        assert_eq!(listed.json, json!([]));
    }

    #[sqlx::test]
    async fn a_key_maps_to_one_account(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        app.post("/user/keys")
            .cookie(&alice)
            .json(json!({ "key": ED25519 }))
            .send()
            .await;
        let other_comment = ED25519.replace("alice@laptop", "copy");
        for (cookie, key) in [(&alice, ED25519), (&bob, other_comment.as_str())] {
            let reply = app
                .post("/user/keys")
                .cookie(cookie)
                .json(json!({ "key": key }))
                .send()
                .await;
            assert_eq!(
                (reply.status, reply.code()),
                (StatusCode::CONFLICT, "key_taken")
            );
        }
    }

    #[sqlx::test]
    async fn delete_own_key_only(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        let bob = app.signup("bob").await;
        let id = app
            .post("/user/keys")
            .cookie(&alice)
            .json(json!({ "key": ED25519 }))
            .send()
            .await
            .json["id"]
            .as_i64()
            .unwrap();

        let reply = app
            .delete(&format!("/user/keys/{id}"))
            .cookie(&bob)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        let reply = app
            .delete(&format!("/user/keys/{id}"))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NO_CONTENT);
        assert_eq!(
            app.get("/user/keys").cookie(&alice).send().await.json,
            json!([])
        );
        let reply = app
            .delete(&format!("/user/keys/{id}"))
            .cookie(&alice)
            .send()
            .await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        let reply = app
            .post("/user/keys")
            .cookie(&bob)
            .json(json!({ "key": ED25519 }))
            .send()
            .await;
        assert_eq!(
            reply.status,
            StatusCode::CREATED,
            "a deleted key can move accounts"
        );
    }

    #[sqlx::test]
    async fn keys_need_a_session(db: PgPool) {
        let app = TestApp::new(db).await;
        let cookie = app.signup("alice").await;
        let token = app.token(&cookie, &["repo:write"]).await;
        for call in [
            app.get("/user/keys"),
            app.post("/user/keys").json(json!({ "key": ED25519 })),
            app.delete("/user/keys/1"),
        ] {
            assert_eq!(
                call.bearer(&token).send().await.status,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            app.get("/user/keys").send().await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[sqlx::test]
    async fn misspelt_fields_are_refused(db: PgPool) {
        let app = TestApp::new(db).await;
        let alice = app.signup("alice").await;
        for (call, body, field) in [(
            app.post("/user/keys"),
            json!({ "key": ED25519, "name": "laptop" }),
            "name",
        )] {
            unknown(&call.cookie(&alice).json(body).send().await, field);
        }
    }
}
