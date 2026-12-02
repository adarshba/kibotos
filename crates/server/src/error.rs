use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use thiserror::Error;
use tokio::task::JoinError;
use utoipa::ToSchema;

type Source = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{message}")]
    Invalid {
        code: &'static str,
        field: &'static str,
        message: String,
    },
    #[error("{message}")]
    Unprocessable {
        field: Option<String>,
        message: String,
    },
    #[error("sign in to continue")]
    Unauthenticated,
    #[error("wrong login or password")]
    BadCredentials,
    #[error("current password is wrong")]
    WrongPassword,
    #[error("this request needs the X-Kibotos-Csrf header")]
    CsrfRequired,
    #[error("signup is closed")]
    SignupClosed,
    #[error("you do not have permission to do this")]
    Forbidden,
    #[error("{0}")]
    Restricted(String),
    #[error("not found")]
    NotFound,
    #[error("no branch, tag or commit by that name")]
    UnknownRef,
    #[error("{message}")]
    Conflict { code: &'static str, message: String },
    #[error("{0}")]
    UnsupportedMedia(&'static str),
    #[error("the request body is over the size limit")]
    PayloadTooLarge,
    #[error("too many failed attempts, try again later")]
    RateLimited { retry_after: u64 },
    #[error("{0} unavailable")]
    Unavailable(&'static str),
    #[error("too many live logs are open; try again later")]
    TooManyStreams,
    #[error("the signature does not match the URL")]
    BadSignature,
    #[error("the image could not be loaded")]
    Upstream,
    #[error(
        "Bitbucket could not be reached at that URL; check it and that this server can reach it"
    )]
    BitbucketUnreachable,
    #[error("internal error")]
    Internal(#[source] Source),
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
}

impl AppError {
    pub fn invalid(field: &'static str, message: impl Into<String>) -> Self {
        AppError::Invalid {
            code: "invalid",
            field,
            message: message.into(),
        }
    }

    pub fn internal(err: impl Into<Source>) -> Self {
        AppError::Internal(err.into())
    }

    pub fn status(&self) -> StatusCode {
        match self {
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::Invalid { .. } | AppError::Unprocessable { .. } => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            AppError::Unauthenticated | AppError::BadCredentials => StatusCode::UNAUTHORIZED,
            AppError::WrongPassword
            | AppError::CsrfRequired
            | AppError::SignupClosed
            | AppError::Forbidden
            | AppError::Restricted(_)
            | AppError::BadSignature => StatusCode::FORBIDDEN,
            AppError::NotFound | AppError::UnknownRef => StatusCode::NOT_FOUND,
            AppError::Conflict { .. } => StatusCode::CONFLICT,
            AppError::UnsupportedMedia(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            AppError::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            AppError::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            AppError::Unavailable(_) | AppError::TooManyStreams => StatusCode::SERVICE_UNAVAILABLE,
            AppError::Upstream | AppError::BitbucketUnreachable => StatusCode::BAD_GATEWAY,
            AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn code(&self) -> &'static str {
        match self {
            AppError::BadRequest(_) => "bad_request",
            AppError::Invalid { code, .. } | AppError::Conflict { code, .. } => code,
            AppError::Unprocessable { .. } => "invalid",
            AppError::Unauthenticated => "unauthenticated",
            AppError::BadCredentials | AppError::WrongPassword => "bad_credentials",
            AppError::CsrfRequired => "csrf_required",
            AppError::SignupClosed => "signup_closed",
            AppError::Forbidden => "forbidden",
            AppError::Restricted(_) => "branch_permission",
            AppError::NotFound => "not_found",
            AppError::UnknownRef => "unknown_ref",
            AppError::UnsupportedMedia(_) => "unsupported_media_type",
            AppError::PayloadTooLarge => "payload_too_large",
            AppError::RateLimited { .. } => "rate_limited",
            AppError::Unavailable(_) => "unavailable",
            AppError::TooManyStreams => "too_many_streams",
            AppError::BadSignature => "bad_signature",
            AppError::Upstream => "upstream",
            AppError::BitbucketUnreachable => "bitbucket_unreachable",
            AppError::Internal(_) => "internal",
        }
    }
}

impl From<kibotos_db::Error> for AppError {
    fn from(err: kibotos_db::Error) -> Self {
        use kibotos_db::Error;
        let code = match err {
            Error::UsernameTaken => "username_taken",
            Error::EmailTaken => "email_taken",
            Error::TokenNameTaken => "token_name_taken",
            Error::KeyTaken => "key_taken",
            Error::RepoExists => "repo_exists",
            Error::LabelTaken => "label_taken",
            Error::MilestoneTaken => "milestone_taken",
            Error::PullExists => "pull_exists",
            Error::RestrictionExists => "restriction_exists",
            Error::RunnerExists => "runner_exists",
            Error::Finished => "finished",
            Error::NotFinished => "not_finished",
            Error::LeaseLost => "lease_lost",
            Error::JobCanceled => "job_canceled",
            Error::NameTaken => "name_taken",
            Error::LastOwner => "last_owner",
            Error::TeamExists => "team_exists",
            Error::HookDisabled => "webhook_disabled",
            Error::ImportRunning => "import_running",
            Error::NotRunning => "not_running",
            Error::Sqlx(_) | Error::Migrate(_) => return AppError::internal(err),
        };
        AppError::Conflict {
            code,
            message: err.to_string(),
        }
    }
}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        AppError::internal(err)
    }
}

impl From<kibotos_git::Error> for AppError {
    fn from(err: kibotos_git::Error) -> Self {
        use kibotos_git::Error;
        match err {
            Error::Missing(path) => {
                tracing::warn!(path = %path.display(), "repository directory missing");
                AppError::NotFound
            }
            Error::Occupied(path) => {
                tracing::warn!(path = %path.display(), "repository directory already holds refs");
                AppError::Conflict {
                    code: "path_occupied",
                    message: "the server already holds a folder with commits at that repository's path; an operator must remove it".into(),
                }
            }
            Error::UnknownRev(_) => AppError::UnknownRef,
            Error::NoPath(_) | Error::UnknownCommit(_) => AppError::NotFound,
            err => AppError::internal(err),
        }
    }
}

impl From<JoinError> for AppError {
    fn from(err: JoinError) -> Self {
        AppError::internal(err)
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if let AppError::Internal(err) = &self {
            tracing::error!(err = %err, "request failed");
        }
        let body = ErrorBody {
            error: ErrorDetail {
                code: self.code().to_owned(),
                message: self.to_string(),
                field: match &self {
                    AppError::Invalid { field, .. } => Some((*field).to_owned()),
                    AppError::Unprocessable { field, .. } => field.clone(),
                    _ => None,
                },
            },
        };
        let mut res = (self.status(), Json(body)).into_response();
        if let AppError::RateLimited { retry_after } = self {
            res.headers_mut()
                .insert(header::RETRY_AFTER, retry_after.into());
        }
        res
    }
}
