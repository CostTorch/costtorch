//! Route definitions and router assembly.

pub mod allocation_streams;
pub mod dimension_input;
pub mod dimensions;
pub mod health;
pub mod ingest;
pub mod ingestion;
pub mod provenance;
pub mod query;
pub mod query_helpers;
pub mod reconciliation;
pub mod schema;
pub mod summary;
pub mod tables;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use flate2::{Compression, write::GzEncoder};
use rust_embed::RustEmbed;
use sha2::{Digest, Sha256};
use std::io::Write;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::Level;

use crate::browser_sessions;
use crate::identities::IdentityProtocol;
use crate::security::{RouteAccess, authorize_policy};
use crate::state::AppState;

// A draft reference and a telemetry request must accept the same stream names.
fn valid_stream_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_alphanumeric())
        && name.len() <= 128
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
}

/// Build the complete API router with all routes and middleware.
///
/// The router uses these middleware components:
///
/// 1. Explicit per-route-group roles, admission budgets, deadlines, and a CORS origin allow-list.
/// 2. Request ID generation and response propagation.
/// 3. HTTP tracing with request and response metadata.
pub fn api_router(state: std::sync::Arc<AppState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(state.cors_origins.clone())
        .allow_methods([
            axum::http::Method::GET,
            axum::http::Method::POST,
            axum::http::Method::DELETE,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::CONTENT_ENCODING,
            header::AUTHORIZATION,
            HeaderName::from_static("idempotency-key"),
            HeaderName::from_static("x-request-id"),
        ]);

    let with_access = |router: Router<std::sync::Arc<AppState>>, access: RouteAccess| {
        router.layer(axum::middleware::from_fn_with_state(
            (state.clone(), access),
            authorize_policy,
        ))
    };

    let public_unbounded = with_access(
        Router::new().route("/live", get(health::live)),
        RouteAccess::PublicUnbounded,
    );

    let public_capabilities = with_access(
        Router::new().route("/capabilities", get(crate::security::capabilities)),
        RouteAccess::PublicCapabilities,
    );

    let public_probed = with_access(
        Router::new()
            .route("/health", get(health::health))
            .route("/ready", get(health::ready)),
        RouteAccess::PublicProbed,
    );

    let read_routes = with_access(
        Router::new()
            // Query (cost & usage + other FOCUS datasets)
            .route("/query", post(query::execute_query))
            .route("/sku-prices", get(tables::sku_prices))
            .route(
                "/billing-periods/query",
                post(tables::execute_billing_periods_query),
            )
            .route(
                "/invoice-details/query",
                post(tables::execute_invoice_details_query),
            )
            .route(
                "/contract-commitments/query",
                post(tables::execute_contract_commitments_query),
            )
            // Proposals, charts, releases, actors (read)
            .route("/actors", get(crate::identities::list))
            .route("/change-sets", get(crate::proposals::list))
            .route("/change-sets/{id}", get(crate::proposals::get))
            .route("/validation-runs/{id}", get(crate::proposals::run))
            .route("/charts", get(crate::proposals::charts))
            .route("/charts/{name}/result", get(crate::proposals::chart_result))
            .route("/releases", get(crate::proposals::releases))
            // Dimensions & telemetry streams (read / dry-run)
            .route("/dimensions", get(dimensions::list_dimensions))
            .route("/dimensions/validate", post(dimensions::validate_dimension))
            .route("/dimensions/preview", post(dimensions::preview_dimension))
            .route("/dimensions/{name}", get(dimensions::get_dimension))
            .route(
                "/dimensions/{name}/values",
                get(dimensions::dimension_values),
            )
            .route("/allocation-streams", get(allocation_streams::list_streams))
            .route(
                "/allocation-streams/{name}",
                get(allocation_streams::get_stream),
            )
            // Discovery, reconciliation, and read-only ingestion inspection
            .route("/schema", get(schema::get_schema))
            .route("/summary", get(summary::get_summary))
            .route(
                "/reconciliation/invoice-tie-out",
                post(reconciliation::invoice_tie_out_route),
            )
            .route("/ingestion/sources", get(ingestion::list_sources))
            .route(
                "/ingestion/connection-profiles",
                get(ingestion::list_connection_profiles),
            )
            .route("/ingestion/sources/{id}", get(ingestion::get_source))
            .route(
                "/ingestion/sources/{id}/imports",
                get(ingestion::list_imports),
            )
            .route("/ingestion/deliveries/{id}", get(provenance::get_delivery)),
        RouteAccess::Read,
    );

    let proposal_writes = with_access(
        Router::new()
            .route("/change-sets", post(crate::proposals::create))
            .route("/change-sets/{id}", post(crate::proposals::edit))
            .route("/change-sets/{id}/rebase", post(crate::proposals::rebase))
            .route(
                "/change-sets/{id}/validate",
                post(crate::proposals::validate_route),
            )
            .route("/change-sets/{id}/commit", post(crate::proposals::commit))
            .route(
                "/validation-runs/{id}/cancel",
                post(crate::proposals::cancel),
            )
            .route("/releases/{id}/rollback", post(crate::proposals::rollback)),
        RouteAccess::ProposalWrite,
    );

    let assistant_routes = with_access(
        Router::new().route("/assistant", post(crate::assistant::respond)),
        RouteAccess::Assistant,
    );

    let writer_routes = with_access(
        Router::new()
            .route("/actors", post(crate::identities::create))
            .route("/actors/{id}/revoke", post(crate::identities::revoke))
            .route(
                "/allocation-streams/{name}/records/sum",
                post(allocation_streams::sum_records),
            )
            .route(
                "/allocation-streams/{name}/records/replace",
                post(allocation_streams::replace_records),
            )
            .route(
                "/allocation-streams/{name}/records/delete",
                post(allocation_streams::delete_records),
            )
            .route("/ingest", post(ingest::ingest_csv))
            .route("/ingestion/sources", post(ingestion::create_source))
            .route("/ingestion/sources/{id}", patch(ingestion::update_source))
            .route(
                "/ingestion/sources/{id}/test",
                post(ingestion::test_connection),
            )
            .route("/ingestion/sources/{id}/sync", post(ingestion::sync_source))
            .route(
                "/ingestion/deliveries/{id}/rows",
                get(provenance::get_delivery_rows),
            )
            .route(
                "/ingestion/deliveries/{id}/content",
                get(provenance::get_delivery_content),
            ),
        RouteAccess::Writer,
    );

    let retired_dimension_writes = with_access(
        Router::new()
            .route("/dimensions", post(dimensions::create_dimension))
            .route("/dimensions/apply", post(dimensions::apply_dimension))
            .route("/dimensions/{name}", delete(dimensions::delete_dimension)),
        RouteAccess::RetiredDimensionWrite,
    );

    let api_routes = Router::new()
        .merge(public_unbounded)
        .merge(public_capabilities)
        .merge(public_probed)
        .merge(read_routes)
        .merge(proposal_writes)
        .merge(assistant_routes)
        .merge(writer_routes)
        .merge(retired_dimension_writes)
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state.clone());

    let login_admission = |protocol| {
        axum::middleware::from_fn_with_state(
            (state.clone(), protocol),
            browser_sessions::admit_login,
        )
    };
    let navigation = axum::middleware::from_fn(browser_sessions::finish_login_navigation);
    let saml_routes = Router::new()
        .route("/{id}/login", get(crate::sso::login))
        .route("/{id}/acs", post(crate::sso::acs))
        .route_layer(navigation.clone())
        .route("/{id}/metadata", get(crate::sso::metadata))
        .layer(axum::extract::DefaultBodyLimit::max(128 * 1024))
        .layer(login_admission(IdentityProtocol::Saml));
    let oidc_routes = Router::new()
        .route("/{id}/login", get(crate::oidc::login))
        .route("/{id}/callback", get(crate::oidc::callback))
        .route_layer(navigation)
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .layer(login_admission(IdentityProtocol::Oidc));
    let logout_routes = Router::new()
        .route("/logout", post(browser_sessions::logout_session))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            browser_sessions::admit_logout,
        ));
    let auth_routes = Router::new()
        .nest("/saml", saml_routes)
        .nest("/oidc", oidc_routes)
        .merge(logout_routes)
        .with_state(state.clone());
    let scim_routes = crate::scim::router(state);

    Router::new()
        .nest("/api/v1/auth", auth_routes)
        .nest("/scim/v2", scim_routes)
        .nest("/api/v1", api_routes)
        // Serve embedded UI assets as the fallback.
        .fallback(get(serve_ui))
        // Create one structured span for each HTTP request.
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|req: &Request| {
                    let request_id = req
                        .headers()
                        .get("x-request-id")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("-");

                    tracing::span!(
                        Level::INFO,
                        "http_request",
                        method = %req.method(),
                        path = %req.uri().path(),
                        request_id = %request_id,
                        version = ?req.version(),
                    )
                })
                .on_request(|req: &Request, _span: &tracing::Span| {
                    tracing::info!(
                        method = %req.method(),
                        path = %req.uri().path(),
                        "→ request started"
                    );
                })
                .on_response(tower_http::trace::DefaultOnResponse::new().level(Level::INFO))
                .on_failure(tower_http::trace::DefaultOnFailure::new().level(Level::ERROR)),
        )
        // Assign or accept an x-request-id and return it in the response.
        .layer(axum::middleware::from_fn(request_id_middleware))
        // Apply CORS as the outer layer.
        .layer(cors)
        .layer(axum::middleware::from_fn(response_security_headers))
}

/// Generate or accept an `x-request-id` and return it in the response.
async fn request_id_middleware(mut req: Request, next: Next) -> Response {
    const NAME: HeaderName = HeaderName::from_static("x-request-id");
    let id = req
        .headers()
        .get(&NAME)
        .and_then(|v| v.to_str().ok())
        .filter(|value| {
            value.len() <= 64
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
    let Ok(val) = HeaderValue::from_str(&id) else {
        return next.run(req).await;
    };
    let _ = req.headers_mut().insert(NAME, val.clone());
    let mut resp = next.run(req).await;
    let _ = resp.headers_mut().insert(NAME, val);
    resp
}

async fn response_security_headers(request: Request, next: Next) -> Response {
    let api =
        request.uri().path().starts_with("/api/") || request.uri().path().starts_with("/scim/");
    let mut response = next.run(request).await;
    if api {
        let _ = response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
        (
            "content-security-policy",
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    ] {
        let _ = response.headers_mut().insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    response
}

// ── Embedded UI assets ─────────────────────────────────────────────────

/// Static UI assets that are embedded at compile time.
#[derive(RustEmbed)]
#[folder = "../../ui/"]
struct UiAssets;

/// Serve an embedded UI asset with strong `ETag` revalidation and optional gzip compression.
///
/// `/` serves `index.html`. Other paths first select a file in `ui/`.
/// An unmatched path also serves `index.html` for client-side routing.
async fn serve_ui(headers: HeaderMap, uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };

    // Serve index.html for client-side routes.
    let (path, file) = if let Some(file) = UiAssets::get(path) {
        (path, file)
    } else if let Some(file) = UiAssets::get("index.html") {
        ("index.html", file)
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    build_ui_response(path, file.data, &headers)
}

fn build_ui_response(
    path: &str,
    data: std::borrow::Cow<'static, [u8]>,
    headers: &HeaderMap,
) -> Response {
    let digest = Sha256::digest(&data);
    let etag = format!("\"{}\"", hex::encode(&digest[..8]));
    let response = Response::builder()
        .header(header::ETAG, &etag)
        .header(header::CACHE_CONTROL, NO_CACHE)
        .header(header::VARY, "Accept-Encoding");

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',')
                .any(|tag| tag.trim() == etag || tag.trim() == "*")
        })
    {
        return response
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .unwrap();
    }

    let accepts_gzip = is_compressible(path)
        && data.len() >= 1024
        && headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| {
                value.split(',').any(|part| {
                    part.split(';')
                        .next()
                        .is_some_and(|enc| enc.trim().eq_ignore_ascii_case("gzip"))
                })
            });

    let response = response.header(header::CONTENT_TYPE, content_type(path));
    if accepts_gzip {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        if encoder.write_all(&data).is_ok()
            && let Ok(compressed) = encoder.finish()
        {
            return response
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(compressed))
                .unwrap();
        }
    }

    response.body(Body::from(data)).unwrap()
}

fn is_compressible(path: &str) -> bool {
    let ext = std::path::Path::new(path).extension();
    let is = |s: &str| ext.is_some_and(|e| e.eq_ignore_ascii_case(s));
    is("js") || is("mjs") || is("css") || is("html") || is("svg") || is("json")
}

/// Map each supported file extension to a content type.
fn content_type(path: &str) -> &'static str {
    let ext = std::path::Path::new(path).extension();
    let is = |s: &str| ext.is_some_and(|e| e.eq_ignore_ascii_case(s));
    if is("js") || is("mjs") {
        "application/javascript; charset=utf-8"
    } else if is("css") {
        "text/css; charset=utf-8"
    } else if is("woff2") {
        "font/woff2"
    } else if is("txt") {
        "text/plain; charset=utf-8"
    } else if is("svg") {
        "image/svg+xml"
    } else if is("json") {
        "application/json; charset=utf-8"
    } else if is("png") {
        "image/png"
    } else if is("ico") {
        "image/x-icon"
    } else {
        "text/html; charset=utf-8"
    }
}

/// Disable caching for all embedded UI assets.
const NO_CACHE: &str = "no-cache";

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    fn app() -> Router {
        Router::new()
            .route("/x", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(request_id_middleware))
    }

    #[tokio::test]
    async fn generates_id_when_absent() {
        let resp = app()
            .oneshot(Request::builder().uri("/x").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get("x-request-id").is_some());
    }

    #[tokio::test]
    async fn echoes_id_when_present() {
        let resp = app()
            .oneshot(
                Request::builder()
                    .uri("/x")
                    .header("x-request-id", "abc-123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.headers().get("x-request-id").unwrap(), "abc-123");
    }

    // ── UI fallback tests ────────────────────────────────────

    fn ui_router() -> Router {
        Router::new()
            .route("/api/v1/health", get(|| async { "ok" }))
            .fallback(get(serve_ui))
    }

    async fn ui_get(uri: &str) -> Response {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let response = ui_router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        response
    }

    #[tokio::test]
    async fn ui_fallback_serves_index() {
        let resp = ui_get("/").await;
        let body = axum::body::to_bytes(resp.into_body(), 100_000)
            .await
            .unwrap();
        let text = std::str::from_utf8(&body).unwrap();
        assert!(
            text.contains("CostTorch"),
            "index.html should contain 'CostTorch'"
        );
    }

    #[tokio::test]
    async fn api_routes_bypass_ui_fallback() {
        let resp = ui_get("/api/v1/health").await;
        let body = axum::body::to_bytes(resp.into_body(), 100_000)
            .await
            .unwrap();
        assert_eq!(body, "ok");
    }

    #[tokio::test]
    async fn ui_fallback_serves_js_asset() {
        let resp = ui_get("/js/app.js").await;
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/javascript; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn ui_fallback_serves_embedded_font() {
        let resp = ui_get("/css/fonts/inter-latin-wght-normal.woff2").await;
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "font/woff2");
    }

    #[tokio::test]
    async fn ui_fallback_serves_compiled_css() {
        // The compiled Tailwind stylesheet (ui/css/app.css) is committed and
        // embedded. It must be served at /css/app.css with the CSS MIME so the
        // browser applies it — a wrong MIME silently leaves the page unstyled.
        let resp = ui_get("/css/app.css").await;
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/css; charset=utf-8"
        );
        let body = axum::body::to_bytes(resp.into_body(), 1_000_000)
            .await
            .unwrap();
        assert!(
            body.len() > 1000,
            "compiled CSS should be non-trivial (got {} bytes)",
            body.len()
        );
    }

    #[tokio::test]
    async fn ui_fallback_spa_routing_serves_index() {
        let resp = ui_get("/some/spa/route").await;
        let body = axum::body::to_bytes(resp.into_body(), 100_000)
            .await
            .unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("CostTorch"));
    }

    #[tokio::test]
    async fn ui_fallback_supports_etag_304_and_gzip() {
        let resp = ui_router()
            .oneshot(
                Request::builder()
                    .uri("/js/app.js")
                    .header(header::ACCEPT_ENCODING, "gzip, deflate")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_ENCODING).unwrap(),
            "gzip"
        );
        let etag = resp
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let compressed = axum::body::to_bytes(resp.into_body(), 2_000_000)
            .await
            .unwrap();
        assert!(compressed.len() > 1000);

        let not_modified = ui_router()
            .oneshot(
                Request::builder()
                    .uri("/js/app.js")
                    .header(header::IF_NONE_MATCH, etag)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    }
}
