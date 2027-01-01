//! Shared security-critical parsing and redaction primitives for auth and server config.
//!
//! Centralizing these helpers prevents subtle validation drift across OIDC, SAML,
//! SCIM, bootstrap keys, and assistant endpoint configuration.

use std::fmt;
use url::Url;

/// Configuration domain for redacted JSON parse errors.
#[derive(Debug, Clone, Copy)]
pub enum ParseContext {
    Oidc,
    Saml,
    Scim,
}

impl ParseContext {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Oidc => "Invalid configuration JSON",
            Self::Saml => "Invalid SAML JSON",
            Self::Scim => "SCIM JSON parsing failed",
        }
    }
}

/// Preserved JSON parse diagnostics that never format rejected configuration values.
#[derive(Clone, Copy)]
pub struct SafeParseError {
    context: ParseContext,
    line: u32,
    column: u32,
}

impl SafeParseError {
    /// Capture only the line and column of a `serde_json` failure, never its input text.
    pub fn new(context: ParseContext, error: &serde_json::Error) -> Self {
        Self {
            context,
            line: u32::try_from(error.line()).unwrap_or(u32::MAX),
            column: u32::try_from(error.column()).unwrap_or(u32::MAX),
        }
    }
}

impl fmt::Display for SafeParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at line {} column {}",
            self.context.prefix(),
            self.line,
            self.column
        )
    }
}

impl fmt::Debug for SafeParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for SafeParseError {}

/// Decode exactly 64 ASCII hexadecimal characters into a 32-byte digest or key.
pub fn decode_hex_32(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0_u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Validate an identity or provisioning provider identifier (`1..=64` lowercase ASCII, digits, `-`).
pub fn is_valid_provider_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Allowed URL shape for [`parse_trusted_url`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlPolicy {
    /// Bare HTTPS or literal-loopback HTTP origin (no path beyond `/`, no query, no fragment).
    Origin,
    /// HTTPS or literal-loopback HTTP endpoint with optional path (no query, no fragment).
    Endpoint,
    /// HTTPS or literal-loopback HTTP endpoint with optional path and query (no fragment).
    EndpointWithQuery,
}

/// Return whether an authority string is literally `localhost`, `127.0.0.1`, or `[::1]`
/// with an optional valid decimal `u16` port (rejecting normalized forms like `127.1`).
pub fn is_literal_loopback_authority(authority: &str) -> bool {
    ["localhost", "127.0.0.1", "[::1]"].iter().any(|host| {
        authority == *host
            || authority.strip_prefix(host).is_some_and(|tail| {
                tail.strip_prefix(':').is_some_and(|port| {
                    !port.is_empty()
                        && port.bytes().all(|byte| byte.is_ascii_digit())
                        && port.parse::<u16>().is_ok()
                })
            })
    })
}

/// Parse a strict HTTPS or literal-loopback HTTP URL without embedded credentials,
/// control characters, whitespace, backslashes, or fragments.
///
/// Requires `http://` or `https://` at the very start of `value` and validates both
/// the raw authority string and the parsed host for loopback HTTP so malformed URLs
/// like `http:evil.com/x://localhost` cannot bypass the check.
pub fn parse_trusted_url(value: &str, policy: UrlPolicy) -> Option<Url> {
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace() || character == '\\')
    {
        return None;
    }
    let (raw_scheme, remainder) = value.split_once("://")?;
    if !raw_scheme.eq_ignore_ascii_case("https") && !raw_scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let url = Url::parse(value).ok()?;
    let (authority, suffix) = remainder
        .find(['/', '?', '#'])
        .map_or((remainder, ""), |position| remainder.split_at(position));
    let parsed_loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let literal_loopback = parsed_loopback && is_literal_loopback_authority(authority);
    let allow_path = matches!(policy, UrlPolicy::Endpoint | UrlPolicy::EndpointWithQuery);
    let allow_query = matches!(policy, UrlPolicy::EndpointWithQuery);
    if url.host_str().is_none()
        || authority.contains('@')
        || !url.username().is_empty()
        || url.password().is_some()
        || (!allow_query && url.query().is_some())
        || url.fragment().is_some()
        || (!allow_path && (!matches!(suffix, "" | "/") || url.path() != "/"))
        || (url.scheme() != "https" && !(url.scheme() == "http" && literal_loopback))
    {
        return None;
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_hex_32_accepts_exact_64_hex_and_rejects_malformed() {
        assert_eq!(decode_hex_32(&"a".repeat(64)), Some([0xaa; 32]));
        assert_eq!(decode_hex_32(&"0F".repeat(32)), Some([0x0f; 32]));
        assert_eq!(decode_hex_32(&"a".repeat(63)), None);
        assert_eq!(decode_hex_32(&"a".repeat(65)), None);
        assert_eq!(decode_hex_32(&"g".repeat(64)), None);
    }

    #[test]
    fn provider_id_allows_bounded_lowercase_slugs_only() {
        assert!(is_valid_provider_id("okta-prod-1"));
        assert!(is_valid_provider_id(&"a".repeat(64)));
        assert!(!is_valid_provider_id(""));
        assert!(!is_valid_provider_id(&"a".repeat(65)));
        assert!(!is_valid_provider_id("Okta"));
        assert!(!is_valid_provider_id("okta_prod"));
    }

    #[test]
    fn parse_trusted_url_enforces_https_and_literal_loopback_rules() {
        assert!(parse_trusted_url("https://costtorch.example", UrlPolicy::Origin).is_some());
        assert!(parse_trusted_url("HTTPS://costtorch.example/", UrlPolicy::Origin).is_some());
        assert!(parse_trusted_url("http://localhost:8080", UrlPolicy::Origin).is_some());
        assert!(parse_trusted_url("http://127.0.0.1:8080/v1/chat", UrlPolicy::Endpoint).is_some());
        assert!(parse_trusted_url("http://[::1]:8080", UrlPolicy::Origin).is_some());

        for bad in [
            "http://costtorch.example",
            "http:evil.com/x://localhost",
            "http:evil.com/x://127.0.0.1:8080/v1/chat",
            "http://127.1:8080",
            "http://0x7f000001:8080",
            "http://localhost:99999",
            "http://localhost:",
            "https://user:pass@costtorch.example",
            "https://costtorch.example?a=1",
            "https://costtorch.example#frag",
            "https://costtorch.example\\path",
            "https://costtorch.example/path",
            "https://costtorch.example/.",
            " https://costtorch.example",
        ] {
            assert!(
                parse_trusted_url(bad, UrlPolicy::Origin).is_none(),
                "expected Origin rejection for {bad}"
            );
        }
        // Scheme-delimiter bypass must be rejected under every URL policy.
        for policy in [
            UrlPolicy::Origin,
            UrlPolicy::Endpoint,
            UrlPolicy::EndpointWithQuery,
        ] {
            assert!(
                parse_trusted_url("http:evil.com/x://localhost/v1/chat", policy).is_none(),
                "expected delimiter-bypass rejection for {policy:?}"
            );
        }
        assert!(
            parse_trusted_url("https://costtorch.example/v1/chat", UrlPolicy::Endpoint).is_some()
        );
        assert!(parse_trusted_url("http://127.1/v1/chat", UrlPolicy::Endpoint).is_none());
        assert!(
            parse_trusted_url(
                "https://resource.openai.azure.com/openai/deployments/gpt/chat/completions?api-version=2024-06-01",
                UrlPolicy::Endpoint,
            )
            .is_none()
        );
        assert!(
            parse_trusted_url(
                "https://resource.openai.azure.com/openai/deployments/gpt/chat/completions?api-version=2024-06-01",
                UrlPolicy::EndpointWithQuery,
            )
            .is_some()
        );
        assert!(
            parse_trusted_url(
                "https://resource.openai.azure.com/v1/chat?api-version=2024-06-01#frag",
                UrlPolicy::EndpointWithQuery,
            )
            .is_none()
        );
    }

    #[test]
    fn safe_parse_error_never_leaks_rejected_values() {
        let secret = "super-secret-value-123";
        let raw_err = serde_json::from_str::<u64>(&format!("\"{secret}\"")).unwrap_err();
        let safe = SafeParseError::new(ParseContext::Oidc, &raw_err);
        let formatted = format!("{safe} / {safe:?}");
        assert!(!formatted.contains(secret));
        assert!(formatted.contains("line 1"));
    }
}
