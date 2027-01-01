use std::sync::Arc;

/// Start an outbound HTTP client builder using ring and Mozilla's bundled trust roots.
/// This preserves the trust policy used before reqwest switched to platform roots.
///
/// # Panics
/// Panics if ring does not support rustls's default protocol versions.
pub fn http_client_builder() -> reqwest::ClientBuilder {
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("ring supports the default TLS versions")
    .with_root_certificates(rustls::RootCertStore::from_iter(
        webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
    ))
    .with_no_client_auth();
    reqwest::Client::builder().tls_backend_preconfigured(tls)
}
