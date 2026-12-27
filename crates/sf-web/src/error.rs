//! One error shape for the whole API, and extractors that use it.

use axum::{
    body::Bytes,
    extract::{FromRequest, FromRequestParts, Path, Query, Request},
    http::{request::Parts, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use sf_app::{filter::FilterError, manager::SendError};
use sf_core::Error;
use std::io::ErrorKind;

/// `{"code", "message", "field", "retryable"}`, plus `details` where a code has more to say.
#[derive(Debug, Serialize)]
pub struct ApiError {
    #[serde(skip)]
    pub status: StatusCode,
    /// Stable; match on this, not on `message`.
    pub code: &'static str,
    pub message: String,
    /// The part of the request to correct.
    pub field: Option<String>,
    /// The same request may succeed later.
    pub retryable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            field: None,
            retryable: false,
            details: None,
        }
    }

    pub fn bad(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, message)
    }

    pub fn not_found(what: &str, id: &str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("no such {what}: '{id}'"),
        )
    }

    pub fn field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    pub fn details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// The scenario file or another local resource failed.
    pub fn storage(error: &Error) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage",
            error.to_string(),
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self)).into_response()
    }
}

impl From<FilterError> for ApiError {
    fn from(e: FilterError) -> Self {
        Self::bad("invalid_filter", &e.message)
            .field("filter")
            .details(json!({"position": e.position, "length": e.length}))
    }
}

impl From<SendError> for ApiError {
    fn from(e: SendError) -> Self {
        let message = e.to_string();
        match e {
            SendError::Busy => {
                Self::new(StatusCode::SERVICE_UNAVAILABLE, "busy", message).retryable()
            }
            SendError::DuplicateRequest(_) => {
                Self::conflict("duplicate_req_id", message).field("req_id")
            }
            SendError::Closed => Self::conflict("session_closed", message),
            SendError::Rejected { seq, .. } => {
                Self::new(StatusCode::UNPROCESSABLE_ENTITY, "rejected", message)
                    .details(json!({"seq": seq}))
            }
        }
    }
}

/// Failures of opening or closing a transport.
impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        let message = e.to_string();
        match e {
            Error::Io(e) => match e.kind() {
                ErrorKind::AddrInUse => Self::conflict("address_in_use", message)
                    .field("bind")
                    .retryable(),
                ErrorKind::AddrNotAvailable => {
                    Self::bad("address_not_available", message).field("bind")
                }
                _ => Self::new(StatusCode::BAD_GATEWAY, "connect_failed", message).retryable(),
            },
            Error::Config(_) => Self::bad("invalid_config", message),
            Error::UnknownEndpoint(_) => Self::bad("unknown_endpoint", message),
            Error::Unsupported { .. } => Self::bad("unsupported", message),
            Error::Codec(_) => Self::bad("invalid_payload", message),
            Error::Closed | Error::Backend(_) => {
                Self::new(StatusCode::BAD_GATEWAY, "transport_failed", message).retryable()
            }
        }
    }
}

/// The name in "missing field `x`" and similar, or a leading "x: ".
fn named_field(message: &str) -> Option<String> {
    let quoted = message
        .contains("missing field")
        .then(|| message.split('`').nth(1))
        .flatten();
    let leading = message
        .split_once(": ")
        .map(|(name, _)| name)
        .filter(|name| !name.contains(' '));
    quoted.or(leading).map(str::to_owned)
}

/// Query parameters.
pub struct Params<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Params<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> ApiResult<Self> {
        match Query::<T>::try_from_uri(&parts.uri) {
            Ok(Query(value)) => Ok(Self(value)),
            Err(rejection) => {
                let text = rejection.body_text();
                let text = text
                    .strip_prefix("Failed to deserialize query string: ")
                    .unwrap_or(&text);
                let mut error = ApiError::bad("invalid_query", text);
                error.field = named_field(text);
                Err(error)
            }
        }
    }
}

/// Path parameters.
pub struct Route<T>(pub T);

impl<T: DeserializeOwned + Send, S: Send + Sync> FromRequestParts<S> for Route<T> {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> ApiResult<Self> {
        match Path::<T>::from_request_parts(parts, state).await {
            Ok(Path(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::bad("invalid_path", rejection.body_text())),
        }
    }
}

/// Any body up to the size limit.
pub struct Raw(pub Bytes);

impl<S: Send + Sync> FromRequest<S> for Raw {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> ApiResult<Self> {
        Bytes::from_request(request, state)
            .await
            .map(Self)
            .map_err(|rejection| {
                let code = if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    "payload_too_large"
                } else {
                    "invalid_body"
                };
                ApiError::new(rejection.status(), code, rejection.body_text())
            })
    }
}

/// A JSON body, whatever its content type says.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> ApiResult<Self> {
        let Raw(bytes) = Raw::from_request(request, state).await?;
        let mut json = serde_json::Deserializer::from_slice(&bytes);
        let value: T = serde_path_to_error::deserialize(&mut json).map_err(|e| {
            let path = e.path().to_string();
            let inner = e.into_inner();
            let mut error = ApiError::bad("invalid_json", inner.to_string());
            error.field = match (path.as_str(), named_field(&inner.to_string())) {
                // Broken syntax is nobody's field.
                _ if !inner.is_data() => None,
                (".", name) => name,
                (path, Some(name)) => Some(format!("{path}.{name}")),
                (path, None) => Some(path.to_owned()),
            };
            error
        })?;
        json.end()
            .map_err(|e| ApiError::bad("invalid_json", e.to_string()))?;
        Ok(Self(value))
    }
}
