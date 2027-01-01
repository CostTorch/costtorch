//! API error types and response wrappers.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// Return a payload in the standard JSON success envelope.
pub(crate) const fn success<T: Serialize>(data: T) -> Json<ApiResponse<T>> {
    Json(ApiResponse::success(data))
}

pub(crate) fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::BadRequest {
        message: message.into(),
        details: None,
    }
}

/// Envelope for all successful API responses.
#[derive(Debug, Serialize)]
pub struct ApiResponse<T> {
    /// Whether the request completed successfully.
    pub success: bool,
    /// Successful response payload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    /// Error payload when `success` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorBody>,
}

/// Error body within the response envelope.
#[derive(Debug, Serialize)]
pub struct ErrorBody {
    /// Safe, human-readable failure summary.
    pub message: String,
    /// Optional correction detail safe to expose to the caller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
}

impl<T: Serialize> ApiResponse<T> {
    /// Wrap a successful payload in the standard response envelope.
    #[must_use]
    pub const fn success(data: T) -> Self {
        Self {
            success: true,
            data: Some(data),
            error: None,
        }
    }
}

impl ApiResponse<()> {
    /// Create an error envelope without additional details.
    #[must_use]
    pub const fn error(message: String) -> Self {
        Self::failure(message, None)
    }

    /// Create an error envelope with safe caller-facing details.
    #[must_use]
    pub const fn error_with_details(message: String, details: String) -> Self {
        Self::failure(message, Some(details))
    }

    const fn failure(message: String, details: Option<String>) -> Self {
        Self {
            success: false,
            data: None,
            error: Some(ErrorBody { message, details }),
        }
    }
}

/// Errors that can occur while handling an API request.
#[derive(Debug)]
pub enum ApiError {
    /// 403 — credentials do not own the selected source or operation.
    Forbidden(String),
    /// 400 — malformed request body, invalid parameters.
    BadRequest {
        /// Human-readable error message.
        message: String,
        /// Optional detail that can help a client correct the request.
        details: Option<String>,
    },
    /// 404 — resource not found.
    NotFound(String),
    /// 422 - request with invalid meaning, such as an unknown dimension.
    UnprocessableEntity(String),
    /// 409 — optimistic concurrency or tested-definition conflict.
    Conflict(String),
    /// 504 — `PostgreSQL` cancelled a query after its statement timeout.
    QueryTimeout(String),
    /// 500 — internal server error (never exposes DB details).
    InternalServerError(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden(message) => write!(f, "Forbidden: {message}"),
            Self::BadRequest { message, details } => {
                write!(f, "Bad request: {message}")?;
                if let Some(d) = details {
                    write!(f, " — {d}")?;
                }
                Ok(())
            }
            Self::NotFound(msg) => write!(f, "Not found: {msg}"),
            Self::UnprocessableEntity(msg) => write!(f, "Unprocessable entity: {msg}"),
            Self::Conflict(msg) => write!(f, "Conflict: {msg}"),
            Self::QueryTimeout(msg) => write!(f, "Query timeout: {msg}"),
            Self::InternalServerError(msg) => write!(f, "Internal server error: {msg}"),
        }
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message, details) = match self {
            Self::Forbidden(message) => (StatusCode::FORBIDDEN, message, None),
            Self::BadRequest { message, details } => (StatusCode::BAD_REQUEST, message, details),
            Self::NotFound(msg) => (StatusCode::NOT_FOUND, msg, None),
            Self::UnprocessableEntity(msg) => (StatusCode::UNPROCESSABLE_ENTITY, msg, None),
            Self::Conflict(msg) => (StatusCode::CONFLICT, msg, None),
            Self::QueryTimeout(msg) => (StatusCode::GATEWAY_TIMEOUT, msg, None),
            Self::InternalServerError(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg, None),
        };

        tracing::warn!(%status, %message, details = ?details, "API error");

        let body = ApiResponse::failure(message, details);
        (status, Json(body)).into_response()
    }
}

impl From<costtorch_query::QueryError> for ApiError {
    fn from(err: costtorch_query::QueryError) -> Self {
        use costtorch_query::QueryError;
        match err {
            QueryError::Allocation(costtorch_query::AllocationError::ResultLimitExceeded) => {
                Self::UnprocessableEntity(err.to_string())
            }
            QueryError::InvalidCalculation { message, details } => {
                Self::BadRequest { message, details }
            }
            QueryError::MetricRequest(costtorch_core::metric::MetricRequestError::Bounds(_))
            | QueryError::Allocation(_)
            | QueryError::InvalidQuery(_)
            | QueryError::InvalidExecution(_)
            | QueryError::InvalidColumnName(_)
            | QueryError::InvalidFilterValue { .. }
            | QueryError::ComparisonDateOutOfRange { .. } => bad_request(err.to_string()),
            QueryError::UnsupportedCalculation(_)
            | QueryError::MetricRequest(_)
            | QueryError::UnsupportedMetric(_)
            | QueryError::UnknownDimension(_)
            | QueryError::CurrencyScopeRequired(_)
            | QueryError::ResultLimitExceeded => Self::UnprocessableEntity(err.to_string()),
            QueryError::QueryTimeout { .. } => Self::QueryTimeout(err.to_string()),
            QueryError::StoredDimension { .. } | QueryError::CalculationInvariant(_) => {
                tracing::error!(%err, "Invalid calculation state");
                Self::InternalServerError("Calculation state error".to_string())
            }
            QueryError::DatabaseError(_) => {
                tracing::error!(%err, "Database error during query");
                Self::InternalServerError("Database error".to_string())
            }
        }
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        tracing::error!(%err, "Unexpected database error");
        Self::InternalServerError("Database error".to_string())
    }
}

/// Convenience type alias for handler return types.
pub type ApiResult<T> = Result<Json<ApiResponse<T>>, ApiError>;
