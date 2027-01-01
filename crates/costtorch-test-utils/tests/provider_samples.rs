use costtorch_test_utils::fixtures::{
    DATABRICKS_SAMPLE_CSV, PROVIDER_SAMPLES, ProviderSample, VERCEL_SAMPLE_ACCOUNT,
    VERCEL_SAMPLE_CSV, scoped_vercel_sample_csv,
};

#[test]
fn scoped_vercel_fixture_preserves_every_source_field_and_ordinal() {
    let scoped = scoped_vercel_sample_csv();
    assert_eq!(
        scoped,
        scoped_vercel_sample_csv(),
        "fixture is deterministic"
    );
    let mut original = csv::Reader::from_reader(VERCEL_SAMPLE_CSV.as_bytes());
    let mut prepared = csv::Reader::from_reader(scoped.as_bytes());
    let original_headers = original.headers().expect("original headers").clone();
    let mut expected_headers = original_headers.clone();
    expected_headers.push_field("BillingAccountId");
    assert_eq!(
        prepared.headers().expect("scoped headers"),
        &expected_headers
    );
    assert!(
        !original_headers
            .iter()
            .any(|name| name == "BillingAccountId")
    );

    let original_rows: Vec<_> = original.records().map(Result::unwrap).collect();
    let prepared_rows: Vec<_> = prepared.records().map(Result::unwrap).collect();
    assert_eq!(original_rows.len(), 2_000);
    assert_eq!(prepared_rows.len(), original_rows.len());
    for (mut source, scoped) in original_rows.into_iter().zip(prepared_rows) {
        source.push_field(VERCEL_SAMPLE_ACCOUNT);
        assert_eq!(source, scoped);
    }
}

#[test]
fn databricks_fixture_already_has_explicit_account_scope() {
    let mut reader = csv::Reader::from_reader(DATABRICKS_SAMPLE_CSV.as_bytes());
    let account_index = reader
        .headers()
        .expect("Databricks headers")
        .iter()
        .position(|name| name == "BillingAccountId")
        .expect("explicit account column");
    let rows: Vec<_> = reader.records().map(Result::unwrap).collect();
    assert_eq!(rows.len(), 2_000);
    for row in rows {
        let account = row.get(account_index).expect("account field");
        assert!(!account.trim().is_empty());
        assert!(!account.eq_ignore_ascii_case("NULL"));
    }
}

#[test]
fn generated_samples_match_directory_versions_and_fixture_identities() {
    // The other two directory providers, Vercel and Databricks, are tested above.
    let expected = [
        ("pinecone", "Pinecone", "1.4"),
        ("ovhcloud", "OVHcloud", "1.3"),
        ("mongodb", "MongoDB", "1.3"),
        ("snowflake", "Snowflake", "1.3"),
        ("oracle", "Oracle Cloud", "1.3"),
        ("aws", "AWS", "1.2"),
        ("nebius", "Nebius", "1.2"),
        ("azure", "Microsoft", "1.2"),
        ("gcp", "Google Cloud", "1.2"),
        ("grafana", "Grafana Cloud", "1.2"),
        ("ibm", "IBM Cloud", "1.2"),
        ("redis", "Redis", "1.2"),
        ("stackit", "STACKIT", "1.2"),
        ("alibaba", "Alibaba Cloud", "1.0"),
        ("tencent", "Tencent Cloud", "1.0"),
        ("huawei", "Huawei Cloud", "1.0"),
        ("cloudflare", "Cloudflare", "1.0"),
        ("coreweave", "CoreWeave", "1.0"),
        ("magalu", "Magalu Cloud", "1.0"),
    ];
    assert_eq!(PROVIDER_SAMPLES.len(), expected.len());
    for (slug, name, version) in expected {
        let sample = ProviderSample::by_provider(slug).expect(slug);
        assert_eq!(sample.service_provider_name, name, "{slug}");
        assert_eq!(sample.focus_version, version, "{slug}");
        let mut reader = csv::Reader::from_reader(sample.csv.as_bytes());
        let headers = reader.headers().expect("headers").clone();
        let account = headers
            .iter()
            .position(|header| header == "BillingAccountId")
            .expect("explicit account column");
        let identity = headers
            .iter()
            .position(|header| header == sample.provider_header)
            .expect("provider identity column");
        let expected_account = format!("synthetic-{slug}-account");
        let rows: Vec<_> = reader.records().collect::<Result<_, _>>().expect(slug);
        assert_eq!(rows.len(), 4, "{slug}");
        for row in rows {
            assert_eq!(row.get(account), Some(expected_account.as_str()), "{slug}");
            assert_eq!(row.get(identity), Some(name), "{slug}");
        }
    }
}
