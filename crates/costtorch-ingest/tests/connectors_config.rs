//! Connector configuration is typed, secret-free and scoped to operator profiles.

use costtorch_core::{FocusDataset, FocusVersion};
use costtorch_ingest::connectors::config::{S3ConnectionProfiles, S3SourceConfig};
use serde_json::json;

fn config() -> serde_json::Value {
    json!({"profile_id":"local-export","bucket":"focus-exports","prefix":"focus/","poll_interval_seconds":300,"settle_delay_seconds":60})
}

#[test]
fn source_config_has_no_endpoint_or_credential_escape_hatches() {
    let source: S3SourceConfig = serde_json::from_value(config()).unwrap();
    source.validate().unwrap();
    for (field, value) in [
        ("endpoint", json!("https://untrusted.example")),
        ("secret_access_key", json!("do-not-accept")),
        ("credential_env", json!("UNRELATED_SECRET")),
    ] {
        let mut body = config();
        body[field] = value;
        assert!(serde_json::from_value::<S3SourceConfig>(body).is_err());
    }
    for (field, value) in [
        ("bucket", json!("../elsewhere")),
        ("prefix", json!("../focus/")),
        ("poll_interval_seconds", json!(0)),
        ("expected_dataset", json!("native_billing")),
        ("expected_dataset", json!("SkuPrice")),
        ("focus_version_declared", json!("1.6")),
        ("focus_version_declared", json!("2.0")),
    ] {
        let mut body = config();
        body[field] = value;
        let decoded: S3SourceConfig = serde_json::from_value(body).unwrap();
        assert!(decoded.validate().is_err(), "{field}");
    }
}

#[test]
fn source_accepts_focus_1_5_sku_price_declarations() {
    let mut body = config();
    body["expected_dataset"] = json!("sku_price");
    body["focus_version_declared"] = json!("1.5");
    let source: S3SourceConfig = serde_json::from_value(body).unwrap();
    source.validate().unwrap();
    assert_eq!(
        source.expected_dataset,
        Some(FocusDataset::SkuPrice.to_string())
    );
    assert_eq!(
        source.focus_version_declared,
        Some(FocusVersion::V1_5.to_string())
    );
}

#[test]
fn profiles_expose_choices_without_credentials_or_environment_names() {
    let registry = S3ConnectionProfiles::from_json(&json!([{
        "id":"local-export","label":"Local storage","endpoint":"http://localhost:9000","region":"us-east-1","allow_http":true,
        "credentials":{"type":"environment","access_key_id_env":"COSTTORCH_LOCAL_ACCESS","secret_access_key_env":"COSTTORCH_LOCAL_SECRET"},
        "allowed_buckets":["focus-exports"]
    }]).to_string()).unwrap();
    let safe = serde_json::to_value(registry.safe_profiles()).unwrap();
    assert_eq!(safe[0]["id"], "local-export");
    assert_eq!(safe[0]["auth_method"], "server_environment");
    assert_eq!(safe[0]["endpoint"], "http://localhost:9000");
    assert!(!safe.to_string().contains("COSTTORCH_LOCAL_SECRET"));
    assert!(!safe.to_string().contains("access_key_id_env"));
    assert!(
        registry
            .profile_for(&serde_json::from_value::<S3SourceConfig>(config()).unwrap())
            .is_ok()
    );
    let mut other = config();
    other["bucket"] = json!("another-bucket");
    assert!(
        registry
            .profile_for(&serde_json::from_value::<S3SourceConfig>(other).unwrap())
            .is_err()
    );
}

#[test]
fn profile_endpoints_are_explicit_transport_and_duplicate_profiles_fail_closed() {
    for endpoint in [
        "http://storage.example",
        "https://user:password@storage.example",
        "https://storage.example/?token=hidden",
        "https://storage.example/#hidden",
        "file:///tmp/export",
    ] {
        let registry = S3ConnectionProfiles::from_json(
            &json!([{
                "id":"exports","label":"Exports","endpoint":endpoint,"region":"us-east-1",
                "credentials":{"type":"workload_identity"}
            }])
            .to_string(),
        );
        assert!(registry.is_err(), "{endpoint}");
    }
    let profile = json!({"id":"exports","label":"Exports","endpoint":"https://storage.example","region":"us-east-1","credentials":{"type":"workload_identity"}});
    assert!(
        S3ConnectionProfiles::from_json(&json!([profile.clone(), profile]).to_string()).is_err()
    );
}
