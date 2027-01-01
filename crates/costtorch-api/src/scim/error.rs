//! Safe SCIM error responses.
use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;
use sqlx::error::DatabaseError;

/// A protocol error that never exposes database details or credential values.
#[derive(Debug, Clone, Copy)]
pub struct ScimError {
    status: StatusCode,
    kind: Option<&'static str>,
    detail: &'static str,
}
impl ScimError {
    pub(super) const fn new(
        status: StatusCode,
        kind: Option<&'static str>,
        detail: &'static str,
    ) -> Self {
        Self {
            status,
            kind,
            detail,
        }
    }
    pub(super) const fn invalid(detail: &'static str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, Some("invalidValue"), detail)
    }
    pub(super) const fn syntax() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            Some("invalidSyntax"),
            "Invalid SCIM JSON document",
        )
    }
    pub(super) const fn mutation() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            Some("mutability"),
            "The attribute is immutable or read-only",
        )
    }
    pub(super) const fn path() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            Some("invalidPath"),
            "Unsupported or malformed SCIM attribute path",
        )
    }
    pub(super) const fn no_target() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            Some("noTarget"),
            "The attribute selector did not match a value",
        )
    }
    pub(super) const fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, None, "SCIM resource not found")
    }
    pub(super) const fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            None,
            "A dedicated SCIM bearer credential is required",
        )
    }
    pub(super) const fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            None,
            "Provisioning is temporarily unavailable",
        )
    }
    pub(super) const fn conflict() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            Some("uniqueness"),
            "A scoped SCIM identifier already exists",
        )
    }
    /// RFC 7644 protocol error keyword, if applicable.
    pub const fn scim_type(&self) -> Option<&'static str> {
        self.kind
    }
}
impl From<sqlx::Error> for ScimError {
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(DatabaseError::is_unique_violation)
        {
            Self::conflict()
        } else {
            tracing::error!(error_kind = ?std::mem::discriminant(&error), "SCIM database operation failed");
            Self::unavailable()
        }
    }
}
impl IntoResponse for ScimError {
    fn into_response(self) -> Response {
        let mut value = json!({"schemas":["urn:ietf:params:scim:api:messages:2.0:Error"],"status":self.status.as_u16().to_string(),"detail":self.detail});
        if let Some(kind) = self.kind {
            value["scimType"] = json!(kind);
        }
        let mut response = (self.status, Json(value)).into_response();
        let _ = response.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("application/scim+json"),
        );
        let _ = response.headers_mut().insert(
            header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        if self.status == StatusCode::UNAUTHORIZED {
            let _ = response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                axum::http::HeaderValue::from_static("Bearer realm=\"SCIM\""),
            );
        }
        response
    }
}
