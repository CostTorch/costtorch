//! Signed SAML trust-boundary regressions using disposable test-only RSA credentials.
//!
//! The fixture signer emits a fixed, already canonical XML shape. It signs the
//! altered claims before each negative test, so claim rejection cannot be
//! mistaken for rejection of an invalid cryptographic signature.

#[path = "support/sso.rs"]
mod sso;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rsa::{
    PrivateKey,
    pkcs1v15::SigningKey,
    pkcs8::{EncodePrivateKey as _, EncodePublicKey as _},
};
use saml::{
    Binding, ConsumeResponse, DigestAlgorithm, Endpoint, Identity, IdpDescriptor,
    InMemoryReplayCache, KeyPair, LoginTracker, NameIdFormat, PeerCryptoPolicy, ReplayCache,
    ReplayMode, ServiceProvider, ServiceProviderConfig, SignatureAlgorithm, SpWantSigned,
    SsoResponseBinding, SsoResponseEndpoint, StartLogin, X509Certificate,
};
use sha2::{Digest as _, Sha256};
use std::{
    fmt::Write as _,
    str::FromStr as _,
    sync::OnceLock,
    time::{Duration, SystemTime},
};
use x509_cert::{
    builder::{Builder as _, CertificateBuilder, profile::cabf::Root},
    der::Encode as _,
    name::Name,
    serial_number::SerialNumber,
    spki::SubjectPublicKeyInfoOwned,
    time::Validity,
};

const ASSERTION_NS: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const PROTOCOL_NS: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
const C14N: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
const IDP: &str = "https://idp.example.test/metadata";
const SP: &str = "https://costtorch.example.test/saml";
const ACS: &str = "https://costtorch.example.test/api/v1/auth/saml/company/acs";
const SUBJECT: &str = "immutable-user-123";

struct Fixture {
    sp: ServiceProvider,
    idp: IdpDescriptor,
    tracker: LoginTracker,
    now: SystemTime,
    key: KeyPair,
    cert: X509Certificate,
}

struct Claims {
    issuer: String,
    audience_restrictions: Vec<Vec<String>>,
    destination: String,
    recipient: String,
    response_request: String,
    confirmation_request: String,
    not_before: SystemTime,
    expires: SystemTime,
    confirmation_expires: SystemTime,
    session_expires: SystemTime,
    subject: String,
    condition_extra: String,
    assertion_id: String,
    response_id: String,
    issue_instant: SystemTime,
    include_destination: bool,
    include_authn_statement: bool,
    roles: Vec<String>,
}

#[derive(Clone, Copy)]
enum Signatures {
    Both,
    Response,
    Assertion,
    Neither,
}

impl Fixture {
    fn new() -> Self {
        Self::new_for(SP, ACS)
    }

    fn new_for(entity_id: &str, acs: &str) -> Self {
        let (key, cert) = credentials();
        let idp = IdpDescriptor {
            entity_id: IDP.into(),
            sso_endpoints: vec![Endpoint::redirect("https://idp.example.test/sso", 0, true)],
            slo_endpoints: Vec::new(),
            artifact_resolution_endpoints: Vec::new(),
            signing_certs: vec![cert.clone()],
            encryption_certs: Vec::new(),
            supported_name_id_formats: vec![NameIdFormat::Persistent],
            want_authn_requests_signed: false,
            valid_until: None,
            cache_duration: None,
        };
        let sp = ServiceProvider::new(ServiceProviderConfig {
            entity_id: entity_id.into(),
            acs: vec![SsoResponseEndpoint::post(acs, 0, true)],
            slo: Vec::new(),
            name_id_formats: vec![NameIdFormat::Persistent],
            signing_key: None,
            decryption_key: None,
            sign_authn_requests: false,
            want_signed: SpWantSigned {
                response: true,
                assertions: true,
            },
            allow_unsolicited: false,
            default_peer_crypto_policy: PeerCryptoPolicy::strong_defaults(),
            verifier: None,
            outbound_signature_algorithm: SignatureAlgorithm::RsaSha256,
            outbound_digest_algorithm: DigestAlgorithm::Sha256,
        })
        .unwrap();
        let started = sp
            .start_login(
                &idp,
                StartLogin {
                    relay_state: Some("opaque-browser-correlated-state"),
                    binding: Binding::HttpRedirect,
                    force_authn: false,
                    is_passive: false,
                    requested_name_id_format: Some(NameIdFormat::Persistent),
                    requested_authn_context: None,
                    acs_index: None,
                    acs_url: Some(acs),
                    response_binding: Some(SsoResponseBinding::HttpPost),
                },
            )
            .unwrap();
        Self {
            sp,
            idp,
            tracker: started.tracker,
            now: SystemTime::now(),
            key,
            cert,
        }
    }

    fn claims(&self) -> Claims {
        Claims {
            issuer: IDP.into(),
            audience_restrictions: vec![vec![self.sp.config().entity_id.clone()]],
            destination: self.sp.config().acs[0].url.clone(),
            recipient: self.sp.config().acs[0].url.clone(),
            response_request: self.tracker.request_id().into(),
            confirmation_request: self.tracker.request_id().into(),
            not_before: self.now - Duration::from_secs(30),
            expires: self.now + Duration::from_mins(5),
            confirmation_expires: self.now + Duration::from_mins(3),
            session_expires: self.now + Duration::from_mins(10),
            subject: SUBJECT.into(),
            condition_extra: String::new(),
            assertion_id: "_assertion".into(),
            response_id: "_response".into(),
            issue_instant: self.now,
            include_destination: true,
            include_authn_statement: true,
            roles: Vec::new(),
        }
    }

    fn consume(&self, xml: &str, cache: Option<&dyn ReplayCache>) -> Result<Identity, saml::Error> {
        self.sp.consume_response(ConsumeResponse {
            idp: &self.idp,
            peer_crypto_policy: None,
            saml_response: xml.as_bytes(),
            binding: SsoResponseBinding::HttpPost,
            relay_state: Some("opaque-browser-correlated-state"),
            tracker: Some(&self.tracker),
            expected_destination: &self.sp.config().acs[0].url,
            now: self.now,
            clock_skew: Duration::from_mins(1),
            replay_cache: cache,
            replay_mode: ReplayMode::All,
            holder_of_key_cert: None,
        })
    }

    fn response(&self, claims: &Claims, signatures: Signatures) -> String {
        self.response_with_signer(claims, signatures, &self.key, &self.cert)
    }

    fn response_with_signer(
        &self,
        claims: &Claims,
        signatures: Signatures,
        key: &KeyPair,
        cert: &X509Certificate,
    ) -> String {
        let issuer = format!("<saml:Issuer>{}</saml:Issuer>", claims.issuer);
        let mut restrictions = String::new();
        for group in &claims.audience_restrictions {
            restrictions.push_str("<saml:AudienceRestriction>");
            for audience in group {
                write!(restrictions, "<saml:Audience>{audience}</saml:Audience>").unwrap();
            }
            restrictions.push_str("</saml:AudienceRestriction>");
        }
        let mut body = format!(
            concat!(
                "<saml:Subject><saml:NameID Format=\"urn:oasis:names:tc:SAML:2.0:nameid-format:persistent\">{}",
                "</saml:NameID><saml:SubjectConfirmation Method=\"urn:oasis:names:tc:SAML:2.0:cm:bearer\">",
                "<saml:SubjectConfirmationData InResponseTo=\"{}\" NotOnOrAfter=\"{}\" Recipient=\"{}\">",
                "</saml:SubjectConfirmationData></saml:SubjectConfirmation></saml:Subject>",
                "<saml:Conditions NotBefore=\"{}\" NotOnOrAfter=\"{}\">{}{}",
                "</saml:Conditions><saml:AuthnStatement AuthnInstant=\"{}\" SessionIndex=\"session-123\" ",
                "SessionNotOnOrAfter=\"{}\"><saml:AuthnContext><saml:AuthnContextClassRef>",
                "urn:oasis:names:tc:SAML:2.0:ac:classes:Password</saml:AuthnContextClassRef>",
                "</saml:AuthnContext></saml:AuthnStatement><saml:AttributeStatement>",
                "<saml:Attribute Name=\"display_name\"><saml:AttributeValue>Alice Example</saml:AttributeValue>",
                "</saml:Attribute></saml:AttributeStatement>"
            ),
            claims.subject,
            claims.confirmation_request,
            timestamp(claims.confirmation_expires),
            claims.recipient,
            timestamp(claims.not_before),
            timestamp(claims.expires),
            restrictions,
            claims.condition_extra,
            timestamp(self.now),
            timestamp(claims.session_expires),
        );
        if !claims.include_authn_statement {
            let start = body.find("<saml:AuthnStatement").unwrap();
            let end = body.find("</saml:AuthnStatement>").unwrap() + "</saml:AuthnStatement>".len();
            body.replace_range(start..end, "");
        }
        if !claims.roles.is_empty() {
            let mut values = String::new();
            for role in &claims.roles {
                write!(values, "<saml:AttributeValue>{role}</saml:AttributeValue>").unwrap();
            }
            body = body.replace("</saml:AttributeStatement>", &format!(
                "<saml:Attribute Name=\"roles\">{values}</saml:Attribute></saml:AttributeStatement>"
            ));
        }
        let assertion_open = format!(
            "<saml:Assertion xmlns:saml=\"{ASSERTION_NS}\" ID=\"{}\" IssueInstant=\"{}\" Version=\"2.0\">",
            claims.assertion_id,
            timestamp(claims.issue_instant),
        );
        let unsigned_assertion = format!("{assertion_open}{issuer}{body}</saml:Assertion>");
        let assertion_signature = if matches!(signatures, Signatures::Both | Signatures::Assertion)
        {
            signature(&unsigned_assertion, &claims.assertion_id, key, cert)
        } else {
            String::new()
        };
        let assertion =
            format!("{assertion_open}{issuer}{assertion_signature}{body}</saml:Assertion>");
        let destination = if claims.include_destination {
            format!(" Destination=\"{}\"", claims.destination)
        } else {
            String::new()
        };
        let response_open = format!(
            "<samlp:Response xmlns:samlp=\"{PROTOCOL_NS}\"{destination} ID=\"{}\" InResponseTo=\"{}\" IssueInstant=\"{}\" Version=\"2.0\">",
            claims.response_id,
            claims.response_request,
            timestamp(claims.issue_instant),
        );
        let response_issuer = format!(
            "<saml:Issuer xmlns:saml=\"{ASSERTION_NS}\">{}</saml:Issuer>",
            claims.issuer
        );
        let status = "<samlp:Status><samlp:StatusCode Value=\"urn:oasis:names:tc:SAML:2.0:status:Success\"></samlp:StatusCode></samlp:Status>";
        let unsigned_response =
            format!("{response_open}{response_issuer}{status}{assertion}</samlp:Response>");
        let response_signature = if matches!(signatures, Signatures::Both | Signatures::Response) {
            signature(&unsigned_response, &claims.response_id, key, cert)
        } else {
            String::new()
        };
        format!(
            "{response_open}{response_issuer}{response_signature}{status}{assertion}</samlp:Response>"
        )
    }
}

fn timestamp(value: SystemTime) -> String {
    saml::format_xs_datetime(value).unwrap()
}

fn signature(canonical: &str, id: &str, key: &KeyPair, cert: &X509Certificate) -> String {
    let digest = STANDARD.encode(Sha256::digest(canonical.as_bytes()));
    let info = format!(
        concat!(
            "<ds:SignedInfo xmlns:ds=\"{}\"><ds:CanonicalizationMethod Algorithm=\"{}\">",
            "</ds:CanonicalizationMethod><ds:SignatureMethod Algorithm=\"http://www.w3.org/2001/04/xmldsig-more#rsa-sha256\">",
            "</ds:SignatureMethod><ds:Reference URI=\"#{}\"><ds:Transforms>",
            "<ds:Transform Algorithm=\"http://www.w3.org/2000/09/xmldsig#enveloped-signature\"></ds:Transform>",
            "<ds:Transform Algorithm=\"{}\"></ds:Transform></ds:Transforms>",
            "<ds:DigestMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#sha256\"></ds:DigestMethod>",
            "<ds:DigestValue>{}</ds:DigestValue></ds:Reference></ds:SignedInfo>"
        ),
        DSIG_NS, C14N, id, C14N, digest,
    );
    let value = STANDARD.encode(
        key.sign(SignatureAlgorithm::RsaSha256, info.as_bytes())
            .unwrap(),
    );
    // SignedInfo inherits ds from Signature on the wire. Its canonical form
    // above correctly includes that visibly used namespace at its own root.
    let wire_info = info.replacen(&format!(" xmlns:ds=\"{DSIG_NS}\""), "", 1);
    format!(
        "<ds:Signature xmlns:ds=\"{DSIG_NS}\">{wire_info}<ds:SignatureValue>{value}</ds:SignatureValue><ds:KeyInfo><ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></ds:Signature>",
        cert.to_base64_x509(),
    )
}

#[test]
fn signed_login_preserves_identity_and_upstream_deadlines() {
    let mut fixture = Fixture::new();
    let seconds = fixture
        .now
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    fixture.now = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    let mut claims = fixture.claims();
    // The XML fixture writes millisecond precision. Exercise both a fractional
    // deadline that serializes as .000Z and one with nonzero milliseconds.
    let assertion_deadline = claims.expires;
    claims.expires += Duration::from_micros(1);
    claims.confirmation_expires += Duration::from_millis(123);
    let xml = fixture.response(&claims, Signatures::Both);
    let identity = fixture.consume(&xml, None).unwrap();
    assert_eq!(identity.name_id().value, SUBJECT);
    assert_eq!(identity.assertion_id(), "_assertion");
    assert_eq!(identity.session_index(), Some("session-123"));
    assert_eq!(identity.not_on_or_after(), assertion_deadline);
    assert_eq!(
        identity.subject_confirmation_not_on_or_after(),
        claims.confirmation_expires
    );
    assert_eq!(
        identity.session_not_on_or_after().unwrap(),
        claims.session_expires
    );
    assert_eq!(
        identity.verifying_cert_fingerprint(),
        fixture.cert.fingerprint_sha256()
    );
}

#[test]
fn both_response_and_assertion_signatures_are_required() {
    let fixture = Fixture::new();
    for signatures in [
        Signatures::Neither,
        Signatures::Response,
        Signatures::Assertion,
    ] {
        let xml = fixture.response(&fixture.claims(), signatures);
        assert!(matches!(
            fixture.consume(&xml, None),
            Err(saml::Error::SignatureMissing)
        ));
    }
}

#[test]
fn changed_subject_after_signing_is_rejected() {
    let fixture = Fixture::new();
    let xml = fixture
        .response(&fixture.claims(), Signatures::Both)
        .replace(SUBJECT, "attacker");
    assert!(matches!(
        fixture.consume(&xml, None),
        Err(saml::Error::SignatureVerification { .. })
    ));
}

#[test]
fn inline_attacker_certificate_cannot_replace_pinned_trust() {
    let fixture = Fixture::new();
    let (key, cert) = rogue_credentials();
    let xml = fixture.response_with_signer(&fixture.claims(), Signatures::Both, &key, &cert);
    assert!(matches!(
        fixture.consume(&xml, None),
        Err(saml::Error::SignatureVerification { .. })
    ));
}

#[test]
fn signed_claims_require_expected_issuer_audience_destination_and_recipient() {
    let fixture = Fixture::new();
    let mut claims = fixture.claims();
    claims.issuer = "https://wrong-idp.example.test".into();
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::IssuerMismatch { .. })
    ));
    let mut claims = fixture.claims();
    claims.audience_restrictions = vec![vec!["https://other-sp.example.test".into()]];
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::AudienceMismatch)
    ));
    let mut claims = fixture.claims();
    claims.destination = "https://wrong-sp.example.test/acs".into();
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::DestinationMismatch)
    ));
    let mut claims = fixture.claims();
    claims.recipient = "https://wrong-sp.example.test/acs".into();
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::RecipientMismatch)
    ));
}

#[test]
fn every_signed_audience_restriction_must_admit_costtorch() {
    let fixture = Fixture::new();
    let mut claims = fixture.claims();
    claims
        .audience_restrictions
        .push(vec!["https://other-sp.example.test".into()]);
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::AudienceMismatch)
    ));
    claims.audience_restrictions[1].push(SP.into());
    let _ = fixture
        .consume(&fixture.response(&claims, Signatures::Both), None)
        .unwrap();
    claims.audience_restrictions.clear();
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::AudienceMismatch)
    ));
}

#[test]
fn response_and_confirmation_must_match_the_same_login_request() {
    let fixture = Fixture::new();
    let mut claims = fixture.claims();
    claims.response_request = "_different_request".into();
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::InResponseToMismatch)
    ));
    claims.response_request = fixture.tracker.request_id().into();
    claims.confirmation_request = "_different_request".into();
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::InResponseToMismatch)
    ));
}

#[test]
fn signed_conditions_confirmation_and_session_expiry_are_enforced() {
    let fixture = Fixture::new();
    let expired = fixture.now - Duration::from_mins(2);
    let mut claims = fixture.claims();
    claims.expires = expired;
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::Expired)
    ));
    let mut claims = fixture.claims();
    claims.not_before = fixture.now + Duration::from_mins(2);
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::NotYetValid)
    ));
    let mut claims = fixture.claims();
    claims.confirmation_expires = expired;
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::Expired)
    ));
    let mut claims = fixture.claims();
    claims.session_expires = expired;
    assert!(matches!(
        fixture.consume(&fixture.response(&claims, Signatures::Both), None),
        Err(saml::Error::Expired)
    ));
}

#[test]
fn verified_assertion_can_only_be_consumed_once() {
    let fixture = Fixture::new();
    let cache = InMemoryReplayCache::default();
    let xml = fixture.response(&fixture.claims(), Signatures::Both);
    let _ = fixture.consume(&xml, Some(&cache)).unwrap();
    assert!(matches!(
        fixture.consume(&xml, Some(&cache)),
        Err(saml::Error::AssertionReplay)
    ));
}

#[test]
fn one_time_use_fails_closed_without_a_replay_cache() {
    let fixture = Fixture::new();
    let mut claims = fixture.claims();
    claims.condition_extra = "<saml:OneTimeUse></saml:OneTimeUse>".into();
    let xml = fixture.response(&claims, Signatures::Both);
    assert!(matches!(
        fixture.consume(&xml, None),
        Err(saml::Error::OneTimeUseUnenforceable)
    ));
    let cache = InMemoryReplayCache::default();
    let _ = fixture.consume(&xml, Some(&cache)).unwrap();
    assert!(matches!(
        fixture.consume(&xml, Some(&cache)),
        Err(saml::Error::AssertionReplay)
    ));
}

#[test]
fn xml_wrapping_duplicate_ids_and_external_entities_are_rejected() {
    let fixture = Fixture::new();
    let xml = fixture.response(&fixture.claims(), Signatures::Both);
    // Inject a second object reusing the signed Assertion ID. This must fail
    // at structural parsing before signature lookup can select either object.
    let duplicate = xml.replace("<samlp:Status>", "<samlp:Status ID=\"_assertion\">");
    assert!(matches!(
        fixture.consume(&duplicate, None),
        Err(saml::Error::XmlParse(_))
    ));
    let entity = format!("<!DOCTYPE Response [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]>{xml}");
    assert!(matches!(
        fixture.consume(&entity, None),
        Err(saml::Error::XmlParse(_))
    ));
    let instruction = format!("<?attacker arbitrary?>{xml}");
    assert!(matches!(
        fixture.consume(&instruction, None),
        Err(saml::Error::XmlParse(_))
    ));
}

// Generate independent private credentials in memory at runtime. No private key
// fixture is stored in the repository or needs an external OpenSSL executable.
fn generate_credentials() -> (KeyPair, X509Certificate) {
    let private = PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap();
    let encoded = private.to_pkcs8_der().unwrap();
    let public = private.to_public_key().to_public_key_der().unwrap();
    let signer = SigningKey::<Sha256>::new(private);
    let certificate = CertificateBuilder::new(
        Root::new(
            false,
            Name::from_str("CN=CostTorch disposable SAML test,O=CostTorch,C=US").unwrap(),
        )
        .unwrap(),
        SerialNumber::from(1_u32),
        Validity::from_now(Duration::from_hours(24)).unwrap(),
        SubjectPublicKeyInfoOwned::try_from(public.as_bytes()).unwrap(),
    )
    .unwrap()
    .build::<_, rsa::pkcs1v15::Signature>(&signer)
    .unwrap();
    let cert = X509Certificate::from_der(&certificate.to_der().unwrap()).unwrap();
    let key = KeyPair::from_pkcs8_der(encoded.as_bytes())
        .unwrap()
        .with_certificate(cert.clone())
        .unwrap();
    (key, cert)
}

fn credentials() -> (KeyPair, X509Certificate) {
    static CREDENTIALS: OnceLock<(KeyPair, X509Certificate)> = OnceLock::new();
    CREDENTIALS.get_or_init(generate_credentials).clone()
}

fn rogue_credentials() -> (KeyPair, X509Certificate) {
    static CREDENTIALS: OnceLock<(KeyPair, X509Certificate)> = OnceLock::new();
    CREDENTIALS.get_or_init(generate_credentials).clone()
}

mod http_boundary {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, StatusCode},
        response::Response,
    };
    use costtorch_api::{AppState, routes::api_router, security::AccessPolicy, sso::Sso};
    use costtorch_test_utils::setup_pool;
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use sso::{ORIGIN, named_cookie};
    use std::sync::Arc;
    use tempfile::TempDir;
    use tower::ServiceExt as _;

    const ENTITY: &str = "https://costtorch.example.test/api/v1/auth/saml/company/metadata";
    const CONSUMER: &str = "https://costtorch.example.test/api/v1/auth/saml/company/acs";
    const LOGIN_PATH: &str = "/api/v1/auth/saml/company/login";
    const ACS_PATH: &str = "/api/v1/auth/saml/company/acs";

    struct HttpFixture {
        directory: TempDir,
        config_path: std::path::PathBuf,
        config: Value,
        signer: Fixture,
        pool: PgPool,
        app: axum::Router,
    }

    struct PendingLogin {
        browser: String,
        relay: String,
        request_id: String,
    }

    impl HttpFixture {
        async fn new(label: &str) -> Self {
            let pool = setup_pool(label).await;
            let directory = tempfile::tempdir().unwrap();
            let signer = Fixture::new_for(ENTITY, CONSUMER);
            let metadata = format!(
                concat!(
                    "<md:EntityDescriptor xmlns:md=\"urn:oasis:names:tc:SAML:2.0:metadata\" entityID=\"{}\">",
                    "<md:IDPSSODescriptor protocolSupportEnumeration=\"urn:oasis:names:tc:SAML:2.0:protocol\" WantAuthnRequestsSigned=\"false\">",
                    "<md:KeyDescriptor use=\"signing\"><ds:KeyInfo xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">",
                    "<ds:X509Data><ds:X509Certificate>{}</ds:X509Certificate></ds:X509Data></ds:KeyInfo></md:KeyDescriptor>",
                    "<md:NameIDFormat>urn:oasis:names:tc:SAML:2.0:nameid-format:persistent</md:NameIDFormat>",
                    "<md:SingleSignOnService Binding=\"urn:oasis:names:tc:SAML:2.0:bindings:HTTP-Redirect\" Location=\"https://idp.example.test/sso\"/>",
                    "</md:IDPSSODescriptor></md:EntityDescriptor>"
                ),
                IDP,
                signer.cert.to_base64_x509(),
            );
            std::fs::write(directory.path().join("idp.xml"), metadata).unwrap();
            let config = json!({"public_url":ORIGIN,"providers":[{"id":"company","label":"Company SSO","metadata_path":"idp.xml","default_role":"reader","role_attribute":"roles","role_mappings":{"costtorch-admin":"administrator"}}]});
            let config_path = directory.path().join("saml.json");
            std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
            let app = Self::router(&pool, &config_path);
            Self {
                directory,
                config_path,
                config,
                signer,
                pool,
                app,
            }
        }

        fn router(pool: &PgPool, path: &std::path::Path) -> axum::Router {
            let policy = AccessPolicy::authenticated(
                "fixture-reader-key-00000000000000000000000000000",
                "fixture-writer-key-11111111111111111111111111111",
            )
            .unwrap();
            let mut state = (*AppState::with_access_policy(pool.clone(), policy)).clone();
            state.sso = Some(Sso::load(path, [1; 32]).unwrap());
            api_router(Arc::new(state))
        }

        async fn begin(&self) -> PendingLogin {
            let response = sso::get(&self.app, LOGIN_PATH, None).await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let browser = named_cookie(response.headers(), "__Host-costtorch_saml");
            let location =
                url::Url::parse(response.headers()["location"].to_str().unwrap()).unwrap();
            let relay = location
                .query_pairs()
                .find(|(name, _)| name == "RelayState")
                .unwrap()
                .1
                .into_owned();
            let request_id: String =
                sqlx::query_scalar("SELECT request_id FROM sso_login_requests WHERE relay_hash=$1")
                    .bind(hex::encode(Sha256::digest(relay.as_bytes())))
                    .fetch_one(&self.pool)
                    .await
                    .unwrap();
            PendingLogin {
                browser,
                relay,
                request_id,
            }
        }

        fn claims(&self, login: &PendingLogin) -> Claims {
            let mut claims = self.signer.claims();
            claims.response_request.clone_from(&login.request_id);
            claims.confirmation_request.clone_from(&login.request_id);
            claims.assertion_id = format!("_assertion-{}", login.request_id);
            claims.response_id = format!("_response-{}", login.request_id);
            claims
        }

        async fn complete(&self, login: &PendingLogin, claims: &Claims) -> Response {
            self.post_response(
                Some(&login.browser),
                &login.relay,
                &self.signer.response(claims, Signatures::Both),
            )
            .await
        }

        async fn post_response(&self, browser: Option<&str>, relay: &str, xml: &str) -> Response {
            let form = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("SAMLResponse", &STANDARD.encode(xml))
                .append_pair("RelayState", relay)
                .finish();
            sso::send(&self.app, form_post(ACS_PATH), browser, Body::from(form)).await
        }

        async fn logout(&self, session: &str, csrf: Option<&str>) -> Response {
            let mut request = form_post("/api/v1/auth/logout");
            if let Some(csrf) = csrf {
                request = request
                    .header("x-costtorch-csrf", csrf)
                    .header("origin", ORIGIN);
            }
            sso::send(&self.app, request, Some(session), Body::empty()).await
        }

        async fn assert_forbidden(&self, login: &PendingLogin, claims: &Claims) {
            assert_eq!(
                self.complete(login, claims).await.status(),
                StatusCode::FORBIDDEN
            );
        }
    }

    fn form_post(path: &str) -> axum::http::request::Builder {
        Request::post(path).header("content-type", "application/x-www-form-urlencoded")
    }

    async fn assert_replay_preserves_pending_request_and_role(
        fixture: &HttpFixture,
        assertion_id: &str,
    ) -> PendingLogin {
        let pending = fixture.begin().await;
        let mut duplicate = fixture.claims(&pending);
        duplicate.assertion_id = assertion_id.to_owned();
        // The duplicate is freshly signed for this request but maps to reader.
        // Rejection must leave the administrator role and pending request intact.
        let requests_before = sso::count(&fixture.pool, "requests").await;
        let sessions_before = sso::count(&fixture.pool, "sessions").await;
        fixture.assert_forbidden(&pending, &duplicate).await;
        assert_eq!(sso::count(&fixture.pool, "requests").await, requests_before);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, sessions_before);
        assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
        assert_eq!(sso::count(&fixture.pool, "identities").await, 1);
        let role: String = sqlx::query_scalar("SELECT role FROM platform_actors")
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(role, "administrator");
        pending
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn http_assertion_replay_survives_logout_and_session_cleanup_and_rolls_back() {
        let fixture = HttpFixture::new("saml_http_replay_retention").await;
        let first = fixture.begin().await;
        let mut first_claims = fixture.claims(&first);
        first_claims.roles = vec!["costtorch-admin".into()];
        let response = fixture.complete(&first, &first_claims).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let session = named_cookie(response.headers(), "__Host-costtorch_session");
        let capabilities = sso::capabilities(&fixture.app, Some(&session)).await;
        let csrf = capabilities["csrf_token"].as_str().unwrap();
        let response = fixture.logout(&session, Some(csrf)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
        let retry =
            assert_replay_preserves_pending_request_and_role(&fixture, &first_claims.assertion_id)
                .await;

        // The failed duplicate did not consume correlation: a new assertion
        // using the same pending request can still complete successfully.
        let mut retry_claims = fixture.claims(&retry);
        retry_claims.roles = vec!["costtorch-admin".into()];
        let response = fixture.complete(&retry, &retry_claims).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let session = named_cookie(response.headers(), "__Host-costtorch_session");
        let token = session.split_once('=').unwrap().1;
        let session_hash = hex::encode(Sha256::digest(token.as_bytes()));
        let _ = sqlx::query(
            "UPDATE sso_sessions SET created_at=now()-interval '1 minute',expires_at=now()-interval '1 second' WHERE token_hash=$1",
        )
        .bind(&session_hash)
        .execute(&fixture.pool)
        .await
        .unwrap();

        // Completing another login removes the expired session, while the
        // original assertion is still within its signed validity window.
        let fresh = fixture.begin().await;
        let mut fresh_claims = fixture.claims(&fresh);
        fresh_claims.roles = vec!["costtorch-admin".into()];
        assert_eq!(
            fixture.complete(&fresh, &fresh_claims).await.status(),
            StatusCode::SEE_OTHER
        );
        let old_session: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sso_sessions WHERE token_hash=$1)")
                .bind(session_hash)
                .fetch_one(&fixture.pool)
                .await
                .unwrap();
        assert!(!old_session);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
        let _ =
            assert_replay_preserves_pending_request_and_role(&fixture, &retry_claims.assertion_id)
                .await;
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn http_login_correlates_browser_and_relay_and_consumes_request_once() {
        let fixture = HttpFixture::new("saml_http_correlation").await;
        let login = fixture.begin().await;
        let claims = fixture.claims(&login);
        let xml = fixture.signer.response(&claims, Signatures::Both);
        assert_eq!(
            fixture
                .post_response(None, &login.relay, &xml)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        let other = fixture.begin().await;
        assert_eq!(
            fixture
                .post_response(Some(&other.browser), &login.relay, &xml)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            fixture
                .post_response(Some(&login.browser), &other.relay, &xml)
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(sso::count(&fixture.pool, "actors").await, 0);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
        let response = fixture.complete(&login, &claims).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(response.headers()["location"], "/explore");
        let session = named_cookie(response.headers(), "__Host-costtorch_session");
        let cookie = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|h| h.to_str().unwrap())
            .find(|h| h.starts_with("__Host-costtorch_session="))
            .unwrap();
        assert!(
            cookie.contains("HttpOnly")
                && cookie.contains("Secure")
                && cookie.contains("SameSite=Lax")
                && cookie.contains("Path=/")
        );
        let capabilities = sso::capabilities(&fixture.app, Some(&session)).await;
        assert_eq!(capabilities["signed_in"], true);
        assert_eq!(capabilities["role"], "reader");
        assert_eq!(capabilities["can_read"], true);
        assert_eq!(capabilities["can_write"], false);
        assert!(
            capabilities["csrf_token"]
                .as_str()
                .is_some_and(|value| value.len() == 64)
        );
        let persisted: String = sqlx::query_scalar("SELECT token_hash FROM sso_sessions")
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_ne!(persisted, session.split_once('=').unwrap().1);
        let expiry: chrono::DateTime<chrono::Utc> =
            sqlx::query_scalar("SELECT expires_at FROM sso_sessions")
                .fetch_one(&fixture.pool)
                .await
                .unwrap();
        assert!(SystemTime::from(expiry) <= claims.session_expires);
        fixture.assert_forbidden(&login, &claims).await;
        assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
        assert_eq!(sso::count(&fixture.pool, "identities").await, 1);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn http_concurrent_completions_issue_one_session_and_share_stable_actor() {
        let fixture = HttpFixture::new("saml_http_concurrency").await;
        let login = fixture.begin().await;
        let claims = fixture.claims(&login);
        let (first, second) = tokio::join!(
            fixture.complete(&login, &claims),
            fixture.complete(&login, &claims)
        );
        let mut statuses = [first.status().as_u16(), second.status().as_u16()];
        statuses.sort_unstable();
        assert_eq!(statuses, [303, 403]);
        assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
        let first = fixture.begin().await;
        let second = fixture.begin().await;
        let first_claims = fixture.claims(&first);
        let second_claims = fixture.claims(&second);
        let (first, second) = tokio::join!(
            fixture.complete(&first, &first_claims),
            fixture.complete(&second, &second_claims)
        );
        assert_eq!(first.status(), StatusCode::SEE_OTHER);
        assert_eq!(second.status(), StatusCode::SEE_OTHER);
        assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
        assert_eq!(sso::count(&fixture.pool, "identities").await, 1);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 3);
        assert_eq!(sso::count(&fixture.pool, "requests").await, 0);
        // A fresh correlated request cannot replay an already accepted assertion
        // ID, even when another process could validate its signature again.
        let replay = fixture.begin().await;
        let mut replay_claims = fixture.claims(&replay);
        replay_claims
            .assertion_id
            .clone_from(&first_claims.assertion_id);
        fixture.assert_forbidden(&replay, &replay_claims).await;
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 3);
        assert_eq!(sso::count(&fixture.pool, "requests").await, 1);
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn http_signed_envelope_rejects_missing_destination_stale_times_and_authentication() {
        let fixture = HttpFixture::new("saml_http_envelope").await;
        let login = fixture.begin().await;
        let mut claims = fixture.claims(&login);
        claims.include_destination = false;
        fixture.assert_forbidden(&login, &claims).await;
        let mut claims = fixture.claims(&login);
        claims.issue_instant = fixture.signer.now - Duration::from_secs(601);
        fixture.assert_forbidden(&login, &claims).await;
        let mut claims = fixture.claims(&login);
        claims.issue_instant = fixture.signer.now + Duration::from_secs(121);
        fixture.assert_forbidden(&login, &claims).await;
        let mut claims = fixture.claims(&login);
        claims.include_authn_statement = false;
        fixture.assert_forbidden(&login, &claims).await;
        assert_eq!(sso::count(&fixture.pool, "actors").await, 0);
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
        assert_eq!(sso::count(&fixture.pool, "requests").await, 1);
        assert_eq!(
            fixture
                .complete(&login, &fixture.claims(&login))
                .await
                .status(),
            StatusCode::SEE_OTHER
        );
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn http_role_mapping_revocation_and_configuration_changes_take_effect() {
        let mut fixture = HttpFixture::new("saml_http_identity").await;
        let login = fixture.begin().await;
        let mut claims = fixture.claims(&login);
        claims.roles = vec!["costtorch-admin".into()];
        let response = fixture.complete(&login, &claims).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let administrator = named_cookie(response.headers(), "__Host-costtorch_session");
        assert_eq!(
            sso::capabilities(&fixture.app, Some(&administrator)).await["role"],
            "administrator"
        );
        let login = fixture.begin().await;
        let response = fixture.complete(&login, &fixture.claims(&login)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let reader = named_cookie(response.headers(), "__Host-costtorch_session");
        assert_eq!(
            sso::capabilities(&fixture.app, Some(&reader)).await["role"],
            "reader"
        );
        assert_eq!(
            sso::capabilities(&fixture.app, Some(&administrator)).await["signed_in"],
            false
        );
        assert_eq!(
            sso::count(&fixture.pool, "sessions").await,
            1,
            "role changes revoke prior sessions durably"
        );
        assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
        fixture.config["providers"][0]["default_role"] = json!("editor");
        std::fs::write(
            &fixture.config_path,
            serde_json::to_vec(&fixture.config).unwrap(),
        )
        .unwrap();
        fixture.app = HttpFixture::router(&fixture.pool, &fixture.config_path);
        assert_eq!(
            sso::capabilities(&fixture.app, Some(&reader)).await["signed_in"],
            false
        );
        let _ = sqlx::query("UPDATE platform_actors SET revoked_at=now()")
            .execute(&fixture.pool)
            .await
            .unwrap();
        let login = fixture.begin().await;
        assert_eq!(
            fixture
                .complete(&login, &fixture.claims(&login))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(sso::count(&fixture.pool, "actors").await, 1);
        let revoked: bool =
            sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM platform_actors")
                .fetch_one(&fixture.pool)
                .await
                .unwrap();
        assert!(revoked);
        // Keep the metadata directory alive for all reloads in this test.
        assert!(fixture.directory.path().is_dir());
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn http_logout_requires_session_csrf_and_revokes_the_server_session() {
        let fixture = HttpFixture::new("saml_http_logout").await;
        let login = fixture.begin().await;
        let response = fixture.complete(&login, &fixture.claims(&login)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let session = named_cookie(response.headers(), "__Host-costtorch_session");
        let capabilities = sso::capabilities(&fixture.app, Some(&session)).await;
        let csrf = capabilities["csrf_token"].as_str().unwrap();
        assert_eq!(
            fixture.logout(&session, None).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            fixture
                .logout(&session, Some(&"0".repeat(64)))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
        let response = fixture.logout(&session, Some(csrf)).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get_all("set-cookie")
                .iter()
                .any(|h| h.to_str().unwrap().contains("Max-Age=0"))
        );
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
        assert_eq!(
            sso::capabilities(&fixture.app, Some(&session)).await["signed_in"],
            false
        );
    }

    #[tokio::test]
    #[ignore = "requires PostgreSQL"]
    async fn http_logout_while_sso_disabled_stays_revoked_after_reenable() {
        let fixture = HttpFixture::new("saml_http_disabled_logout").await;
        let login = fixture.begin().await;
        let response = fixture.complete(&login, &fixture.claims(&login)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let session = named_cookie(response.headers(), "__Host-costtorch_session");
        assert_eq!(
            sso::capabilities(&fixture.app, Some(&session)).await["signed_in"],
            true
        );
        let policy = AccessPolicy::authenticated(
            "fixture-reader-key-00000000000000000000000000000",
            "fixture-writer-key-11111111111111111111111111111",
        )
        .unwrap();
        let disabled = api_router(AppState::with_access_policy(fixture.pool.clone(), policy));
        for origin in ["https://attacker.example.test", "null"] {
            let request = Request::builder()
                .method("POST")
                .uri("/api/v1/auth/logout")
                .header("host", "costtorch.example.test")
                .header("origin", origin)
                .header("cookie", &session)
                .body(Body::empty())
                .unwrap();
            assert_eq!(
                disabled.clone().oneshot(request).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 1);
        let request = Request::builder()
            .method("POST")
            .uri("/api/v1/auth/logout")
            .header("host", "costtorch.example.test")
            .header("origin", ORIGIN)
            .header("cookie", &session)
            .body(Body::empty())
            .unwrap();
        let response = disabled.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get_all("set-cookie").iter().count(), 6);
        for name in ["__Host-costtorch_oidc", "costtorch_oidc"] {
            assert!(
                response
                    .headers()
                    .get_all("set-cookie")
                    .iter()
                    .any(|value| value.to_str().unwrap().starts_with(&format!("{name}=;")))
            );
        }
        assert_eq!(sso::count(&fixture.pool, "sessions").await, 0);
        // The saved token remains unusable after restoring precisely the same
        // provider configuration and tracker key, even if a client retained it.
        assert_eq!(
            sso::capabilities(&fixture.app, Some(&session)).await["signed_in"],
            false
        );
    }
}
