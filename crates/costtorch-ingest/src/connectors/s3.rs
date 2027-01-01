//! Bounded read-only S3 listing, conditional downloads and FOCUS text decoding.

use std::io::{Cursor, Read};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use costtorch_core::{FocusDataset, FocusVersion};
use flate2::read::MultiGzDecoder;
use futures_util::TryStreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::{
    ClientOptions, GetOptions, GetRange, GetResult, ObjectMeta, ObjectStore, RetryConfig,
    path::Path,
};
use sha2::{Digest, Sha256};

use super::ConnectorError;
use super::config::{Credentials, S3ConnectionProfiles, S3SourceConfig};

/// Compressed transfer, decompressed text and canonical CSV each have this limit.
pub const MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// Observed metadata for an immutable object revision.
#[derive(Debug, Clone)]
pub struct RemoteObject {
    /// Exact object-store key.
    pub key: String,
    /// Opaque `ETag` used as a read precondition, never interpreted as an MD5 hash.
    pub etag: Option<String>,
    /// Immutable store version when exposed by the endpoint.
    pub version_id: Option<String>,
    /// Compressed transport size in bytes.
    pub size: u64,
    /// Object modification time used by the settling delay.
    pub last_modified: DateTime<Utc>,
    /// Hash of observed metadata binding this stored revision to its key.
    pub revision_key: String,
}

impl RemoteObject {
    fn from_meta(meta: ObjectMeta) -> Self {
        let key = meta.location.to_string();
        let mut identity = Sha256::new();
        for value in [
            key.as_bytes(),
            meta.e_tag.as_deref().unwrap_or("").as_bytes(),
            meta.version.as_deref().unwrap_or("").as_bytes(),
            meta.size.to_string().as_bytes(),
            meta.last_modified.to_rfc3339().as_bytes(),
        ] {
            identity.update(value.len().to_be_bytes());
            identity.update(value);
        }
        Self {
            key,
            etag: meta.e_tag,
            version_id: meta.version,
            size: meta.size,
            last_modified: meta.last_modified,
            revision_key: hex::encode(identity.finalize()),
        }
    }

    /// Return whether this object has aged past `settle_delay_seconds` as of `now`.
    ///
    /// Compares full `chrono::Duration` precision so timestamps slightly in the future
    /// (e.g. `+500ms`) are not treated as settled when `settle_delay_seconds == 0`.
    pub fn is_settled_at(&self, now: DateTime<Utc>, settle_delay_seconds: u64) -> bool {
        let Some(required) = i64::try_from(settle_delay_seconds)
            .ok()
            .and_then(chrono::Duration::try_seconds)
        else {
            return false;
        };
        now.signed_duration_since(self.last_modified) >= required
    }
}

/// Select the first supported, settled object eligible for a bounded read-access probe.
pub(crate) fn select_probe_object(
    objects: &[RemoteObject],
    now: DateTime<Utc>,
    settle_delay_seconds: u64,
) -> Option<&RemoteObject> {
    objects.iter().find(|object| {
        supported_object(&object.key) && object.is_settled_at(now, settle_delay_seconds)
    })
}

/// Bounded listing page; resumption uses the last returned key.
#[derive(Debug)]
pub struct ObjectPage {
    /// Objects in ascending key order.
    pub objects: Vec<RemoteObject>,
    /// Exclusive key cursor when more objects exist under the configured prefix.
    pub next_after: Option<String>,
}

/// Bounded decoded FOCUS content and reproducible content identities.
#[derive(Debug)]
pub struct DecodedObject {
    /// Original CSV or canonical CSV re-encoding of FOCUS JSON Lines.
    pub csv: String,
    /// SHA-256 of exact transport bytes, including gzip encoding when applicable.
    pub raw_sha256: String,
    /// SHA-256 of the ingestion's decoded canonical CSV bytes.
    pub canonical_sha256: String,
    /// Detected FOCUS dataset, independent of the source declaration.
    pub dataset: FocusDataset,
    /// Header-inferred FOCUS model, not a conformance certification.
    pub focus_version_detected: String,
}

/// A connection probe verifies listing and a stable eligible object's read access.
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct ClientConnectionTest {
    /// Whether listing this configured bucket and prefix succeeded.
    pub list_access_verified: bool,
    /// Whether downloading an eligible object was verified.
    /// Null means the first listing page had no stable supported object to test.
    pub object_read_access_verified: Option<bool>,
}

/// Concrete S3 client bound to one validated source and object store backend.
pub struct S3Client {
    store: Arc<dyn ObjectStore>,
    config: S3SourceConfig,
}

impl std::fmt::Debug for S3Client {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("S3Client")
            .field("profile_id", &self.config.profile_id)
            .field("credentials", &"[redacted]")
            .finish_non_exhaustive()
    }
}

/// Build a signed store from validated operator profiles with an explicit retry policy.
///
/// Reader clients retain their bounded retry defaults. Publishers can disable
/// automatic retries when the endpoint cannot enforce conditional writes.
/// Browser-supplied source settings cannot override endpoints or credentials.
///
/// # Errors
/// Rejects invalid configuration, unresolved secret references and client setup.
pub fn build_s3_store(
    config: &S3SourceConfig,
    profiles: &S3ConnectionProfiles,
    retry: RetryConfig,
) -> Result<object_store::aws::AmazonS3, ConnectorError> {
    build_s3_store_with_env(config, profiles, retry, |name| std::env::var(name).ok())
}

/// Build a signed store using an injected environment lookup instead of reading global process env.
///
/// # Errors
/// Rejects invalid configuration, unresolved secret references and client setup.
pub(crate) fn build_s3_store_with_env(
    config: &S3SourceConfig,
    profiles: &S3ConnectionProfiles,
    retry: RetryConfig,
    env: impl Fn(&str) -> Option<String>,
) -> Result<object_store::aws::AmazonS3, ConnectorError> {
    // reqwest's provider-free TLS transport requires an explicit process default.
    // Respect an embedding application's provider; a racing install means one exists.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let profile = profiles.profile_for(config)?;
    let mut builder = match &profile.credentials {
        Credentials::Environment {
            access_key_id_env,
            secret_access_key_env,
            session_token_env,
        } => {
            let credential = |name: &str| {
                env(name)
                    .filter(|value| !value.is_empty())
                    .ok_or(ConnectorError::Credentials)
            };
            let mut builder = AmazonS3Builder::new()
                .with_access_key_id(credential(access_key_id_env)?)
                .with_secret_access_key(credential(secret_access_key_env)?);
            if let Some(name) = session_token_env {
                builder = builder.with_token(credential(name)?);
            }
            builder
        }
        Credentials::WorkloadIdentity => AmazonS3Builder::from_env(),
    };
    // Explicit operator settings always override global AWS environment
    // endpoint settings; browser clients supply only a profile identifier.
    builder = builder
        .with_endpoint(&profile.endpoint)
        .with_region(&profile.region)
        .with_bucket_name(&config.bucket)
        .with_virtual_hosted_style_request(!profile.path_style)
        .with_skip_signature(false)
        .with_allow_http(profile.allow_http)
        .with_client_options(
            ClientOptions::default()
                .with_allow_http(profile.allow_http)
                .with_connect_timeout(Duration::from_secs(5))
                .with_timeout(Duration::from_secs(30)),
        )
        .with_retry(retry);
    Ok(builder.build()?)
}

impl S3Client {
    /// Resolve operator-owned credentials and build a client for a saved source.
    ///
    /// # Errors
    /// Rejects invalid configuration, unresolved secret references and client setup.
    pub fn new(
        config: &S3SourceConfig,
        profiles: &S3ConnectionProfiles,
    ) -> Result<Self, ConnectorError> {
        let store = build_s3_store(
            config,
            profiles,
            RetryConfig {
                max_retries: 2,
                retry_timeout: Duration::from_secs(40),
                ..RetryConfig::default()
            },
        )?;
        Ok(Self {
            store: Arc::new(store),
            config: config.clone(),
        })
    }

    /// Construct a client over an explicit [`ObjectStore`] implementation (such as
    /// `object_store::memory::InMemory`) after validating `config`.
    ///
    /// Test-only so callers cannot bypass operator profile resolution.
    ///
    /// # Errors
    /// Rejects invalid source configurations before binding the store.
    #[cfg(test)]
    pub(crate) fn from_store(
        store: Arc<dyn ObjectStore>,
        config: S3SourceConfig,
    ) -> Result<Self, ConnectorError> {
        config.validate()?;
        Ok(Self { store, config })
    }

    /// Check listing and read access without changing any import state.
    ///
    /// # Errors
    /// Returns safe connector failures for storage or bounded transfer failures.
    pub async fn test(&self) -> Result<ClientConnectionTest, ConnectorError> {
        self.test_with_clock(Utc::now).await
    }

    /// Check listing and read access using an explicit clock sampled *after* listing completes.
    ///
    /// # Errors
    /// Returns safe connector failures for storage or bounded transfer failures.
    pub(crate) async fn test_with_clock(
        &self,
        now: impl FnOnce() -> DateTime<Utc>,
    ) -> Result<ClientConnectionTest, ConnectorError> {
        let page = tokio::time::timeout(PROBE_TIMEOUT / 2, self.list(None, 100))
            .await
            .map_err(|_| ConnectorError::Timeout)??;
        let object = select_probe_object(&page.objects, now(), self.config.settle_delay_seconds);
        if let Some(object) = object {
            let operation = async {
                let range = (object.size > 0).then_some(GetRange::Bounded(0..1));
                let response = self.checked_get(object, range).await?;
                // Read access is independent of processing size and encoding.
                // Dropping the read-only stream creates no import state.
                let mut stream = response.into_stream();
                let _ = stream.try_next().await?;
                Ok::<(), ConnectorError>(())
            };
            tokio::time::timeout(PROBE_TIMEOUT / 2, operation)
                .await
                .map_err(|_| ConnectorError::Timeout)
                .and_then(|result| result)
                .map_err(|error| ConnectorError::ReadProbe(Box::new(error)))?;
        }
        Ok(ClientConnectionTest {
            list_access_verified: true,
            object_read_access_verified: object.map(|_| true),
        })
    }

    /// List at most one thousand objects under this source's exact folder prefix.
    ///
    /// # Errors
    /// Rejects invalid page sizes/cursors and propagates bounded storage failures.
    pub async fn list(
        &self,
        after: Option<String>,
        limit: usize,
    ) -> Result<ObjectPage, ConnectorError> {
        if !(1..=1000).contains(&limit)
            || after
                .as_ref()
                .is_some_and(|key| !key.starts_with(&self.config.prefix))
        {
            return Err(ConnectorError::Configuration(
                "invalid source object-list cursor or page size",
            ));
        }
        let prefix = Path::from(self.config.prefix.as_str());
        let operation = async {
            let mut previous_key = after.clone();
            let mut stream = after.map_or_else(
                || self.store.list(Some(&prefix)),
                |after| {
                    self.store
                        .list_with_offset(Some(&prefix), &Path::from(after))
                },
            );
            let mut objects = Vec::new();
            while let Some(meta) = stream.try_next().await? {
                let object = RemoteObject::from_meta(meta);
                if !object.key.starts_with(&self.config.prefix) {
                    return Err(ConnectorError::Configuration(
                        "storage returned an object outside the source prefix",
                    ));
                }
                if previous_key.as_ref().is_some_and(|key| object.key <= *key) {
                    return Err(ConnectorError::Configuration(
                        "storage listing must return unique ascending keys after the cursor",
                    ));
                }
                previous_key = Some(object.key.clone());
                objects.push(object);
                if objects.len() > limit {
                    break;
                }
            }
            let has_more = objects.len() > limit;
            objects.truncate(limit);
            let next_after = has_more
                .then(|| objects.last().map(|object| object.key.clone()))
                .flatten();
            Ok(ObjectPage {
                objects,
                next_after,
            })
        };
        tokio::time::timeout(REQUEST_TIMEOUT, operation)
            .await
            .map_err(|_| ConnectorError::Timeout)?
    }

    /// Conditionally download the listed revision and decode bounded FOCUS text.
    ///
    /// # Errors
    /// Rejects unsupported/unstable revisions, oversized content and changed objects.
    pub async fn get(&self, object: &RemoteObject) -> Result<DecodedObject, ConnectorError> {
        let content = self.download(object).await?;
        decode_object(&object.key, content)
    }

    async fn download(&self, object: &RemoteObject) -> Result<Vec<u8>, ConnectorError> {
        if object.size > MAX_OBJECT_BYTES as u64 {
            return Err(ConnectorError::ObjectTooLarge);
        }
        let operation = async {
            let response = self.checked_get(object, None).await?;
            let mut content = Vec::new();
            let mut stream = response.into_stream();
            while let Some(bytes) = stream.try_next().await? {
                if content.len().saturating_add(bytes.len()) > MAX_OBJECT_BYTES {
                    return Err(ConnectorError::ObjectTooLarge);
                }
                content.extend_from_slice(&bytes);
            }
            if content.len() as u64 != object.size {
                return Err(ConnectorError::ObjectChanged);
            }
            Ok(content)
        };
        tokio::time::timeout(REQUEST_TIMEOUT, operation)
            .await
            .map_err(|_| ConnectorError::Timeout)?
    }

    async fn checked_get(
        &self,
        object: &RemoteObject,
        range: Option<GetRange>,
    ) -> Result<GetResult, ConnectorError> {
        if !object.key.starts_with(&self.config.prefix) || !supported_object(&object.key) {
            return Err(ConnectorError::Configuration(
                "object must be a supported FOCUS text file under the source prefix",
            ));
        }
        if object.etag.is_none() && object.version_id.is_none() {
            return Err(ConnectorError::Configuration(
                "object storage must expose an ETag or version for conditional reads",
            ));
        }
        let response = self
            .store
            .get_opts(
                &Path::from(object.key.as_str()),
                GetOptions {
                    if_match: object.etag.clone(),
                    version: object.version_id.clone(),
                    range,
                    ..GetOptions::default()
                },
            )
            .await?;
        // Compatible endpoints may ignore read preconditions. Verify the
        // returned revision before accepting any response bytes. HTTP dates
        // carry seconds while some listings expose fractional seconds.
        if response.meta.location.to_string() != object.key
            || response.meta.size != object.size
            || response.meta.last_modified.timestamp() != object.last_modified.timestamp()
            || object
                .etag
                .as_ref()
                .is_some_and(|etag| response.meta.e_tag.as_ref() != Some(etag))
            || object
                .version_id
                .as_ref()
                .is_some_and(|version| response.meta.version.as_ref() != Some(version))
        {
            return Err(ConnectorError::ObjectChanged);
        }
        Ok(response)
    }
}

/// Whether an object key names one supported FOCUS encoding and optional gzip.
pub fn supported_object(key: &str) -> bool {
    let key = key.strip_suffix(".gz").unwrap_or(key);
    [".csv", ".jsonl", ".ndjson"]
        .iter()
        .any(|suffix| key.ends_with(suffix))
}

fn decode_object(key: &str, content: Vec<u8>) -> Result<DecodedObject, ConnectorError> {
    let raw_sha256 = hex::encode(Sha256::digest(&content));
    let decoded = if key.strip_suffix(".gz").is_some() {
        let mut decoded = Vec::new();
        let _ = MultiGzDecoder::new(Cursor::new(content))
            .take((MAX_OBJECT_BYTES + 1) as u64)
            .read_to_end(&mut decoded)
            .map_err(ConnectorError::Decompression)?;
        if decoded.len() > MAX_OBJECT_BYTES {
            return Err(ConnectorError::ObjectTooLarge);
        }
        decoded
    } else {
        content
    };
    let text = String::from_utf8(decoded).map_err(ConnectorError::Encoding)?;
    let encoding = key.strip_suffix(".gz").unwrap_or(key);
    let csv = if encoding.strip_suffix(".jsonl").is_some()
        || encoding.strip_suffix(".ndjson").is_some()
    {
        crate::focus_jsonl::focus_json_lines_to_csv(&text, MAX_OBJECT_BYTES)
            .map_err(ConnectorError::JsonLines)?
    } else {
        text
    };
    if csv.len() > MAX_OBJECT_BYTES {
        return Err(ConnectorError::ObjectTooLarge);
    }
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader
        .headers()
        .map_err(|_| ConnectorError::Configuration("FOCUS object must have readable CSV headers"))?
        .iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let dataset = FocusDataset::detect_from_headers(&headers);
    let focus_version_detected = FocusVersion::detect_from_headers(&headers).to_string();
    let canonical_sha256 = hex::encode(Sha256::digest(csv.as_bytes()));
    Ok(DecodedObject {
        csv,
        raw_sha256,
        canonical_sha256,
        dataset,
        focus_version_detected,
    })
}

#[cfg(test)]
mod tests {
    use super::{decode_object, supported_object};

    struct FixtureResponse {
        status: &'static str,
        headers: String,
        body: Vec<u8>,
    }

    fn listing(keys: &[String], size: u64, continuation: Option<&str>) -> FixtureResponse {
        use std::fmt::Write as _;
        let objects = keys
            .iter()
            .fold(String::new(), |mut objects, key| {
                write!(objects,"<Contents><Key>{key}</Key><LastModified>2020-01-01T00:00:00.000Z</LastModified><ETag>&quot;stable&quot;</ETag><Size>{size}</Size><StorageClass>STANDARD</StorageClass></Contents>").unwrap();
                objects
            });
        let token = continuation.map_or_else(String::new, |token| {
            format!("<NextContinuationToken>{token}</NextContinuationToken>")
        });
        FixtureResponse {
            status: "200 OK",
            headers: "Content-Type: application/xml\r\n".to_owned(),
            body: format!("<?xml version=\"1.0\"?><ListBucketResult><Name>focus-exports</Name><Prefix>focus/</Prefix><KeyCount>{}</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>{}</IsTruncated>{token}{objects}</ListBucketResult>", keys.len(), continuation.is_some()).into_bytes(),
        }
    }

    fn download(etag: &str, body: &[u8], range_size: Option<u64>) -> FixtureResponse {
        FixtureResponse {
            status: if range_size.is_some() {
                "206 Partial Content"
            } else {
                "200 OK"
            },
            headers: format!(
                "ETag: \"{etag}\"\r\nLast-Modified: Wed, 01 Jan 2020 00:00:00 GMT\r\n{}",
                range_size.map_or_else(String::new, |size| format!(
                    "Content-Range: bytes 0-0/{size}\r\n"
                ))
            ),
            body: body.to_vec(),
        }
    }

    async fn fixture(
        responses: Vec<FixtureResponse>,
    ) -> (super::S3Client, tokio::task::JoinHandle<Vec<String>>) {
        use object_store::aws::AmazonS3Builder;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let mut requests = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0; 2048];
                    let count = stream.read(&mut chunk).await.unwrap();
                    assert!(count > 0, "client sends request headers");
                    request.extend_from_slice(&chunk[..count]);
                    if request.windows(4).any(|part| part == b"\r\n\r\n") {
                        break;
                    }
                    assert!(request.len() < 16_384);
                }
                let request = String::from_utf8(request).unwrap();
                assert!(request.contains("AWS4-HMAC-SHA256"));
                assert!(request.contains("Credential=fixture-access/"));
                assert!(!request.contains("fixture-secret"));
                requests.push(request);
                let headers = format!(
                    "HTTP/1.1 {}\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
                    response.status,
                    response.body.len(),
                    response.headers,
                );
                stream.write_all(headers.as_bytes()).await.unwrap();
                stream.write_all(&response.body).await.unwrap();
            }
            requests
        });
        let config: super::S3SourceConfig = serde_json::from_value(serde_json::json!({
            "profile_id":"fixture", "bucket":"focus-exports", "prefix":"focus/", "settle_delay_seconds":0,
        })).unwrap();
        let store = AmazonS3Builder::new()
            .with_endpoint(format!("http://{address}"))
            .with_region("us-east-1")
            .with_bucket_name(&config.bucket)
            .with_access_key_id("fixture-access")
            .with_secret_access_key("fixture-secret")
            .with_allow_http(true)
            .build()
            .unwrap();
        (
            super::S3Client {
                store: std::sync::Arc::new(store),
                config,
            },
            task,
        )
    }

    async fn requests(task: tokio::task::JoinHandle<Vec<String>>) -> Vec<String> {
        tokio::time::timeout(super::REQUEST_TIMEOUT, task)
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn connection_probe_verifies_signed_read_access_separately_from_decoding() {
        use super::ConnectorError;
        let key = ["focus/broken.csv".to_owned()];
        let (client, task) = fixture(vec![
            listing(&key, 1, None),
            download("stable", b"\xff", Some(1)),
            listing(&key, 1, None),
            download("stable", b"\xff", None),
        ])
        .await;
        let probe = client.test().await.unwrap();
        assert!(probe.list_access_verified);
        assert_eq!(probe.object_read_access_verified, Some(true));
        let object = client.list(None, 1).await.unwrap().objects.remove(0);
        assert!(matches!(
            client.get(&object).await,
            Err(ConnectorError::Encoding(_))
        ));
        let requests = requests(task).await;
        for request in [&requests[1], &requests[3]] {
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("if-match: \"stable\"")
            );
        }
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains("range: bytes=0-0")
        );
        assert!(!requests[3].to_ascii_lowercase().contains("range:"));
    }

    #[tokio::test]
    async fn oversized_objects_do_not_turn_verified_read_access_into_processing_failure() {
        let size = (super::MAX_OBJECT_BYTES + 1) as u64;
        let (client, task) = fixture(vec![
            listing(&["focus/large.csv".to_owned()], size, None),
            download("stable", b"x", Some(size)),
        ])
        .await;
        assert_eq!(
            client.test().await.unwrap().object_read_access_verified,
            Some(true)
        );
        assert!(
            requests(task).await[1]
                .to_ascii_lowercase()
                .contains("range: bytes=0-0")
        );
    }

    #[tokio::test]
    async fn download_rejects_an_endpoint_that_ignores_the_listed_revision_precondition() {
        let (client, task) = fixture(vec![
            listing(&["focus/changed.csv".to_owned()], 1, None),
            download("changed", b"x", None),
        ])
        .await;
        let object = client.list(None, 1).await.unwrap().objects.remove(0);
        assert!(matches!(
            client.get(&object).await,
            Err(super::ConnectorError::ObjectChanged)
        ));
        assert!(
            requests(task).await[1]
                .to_ascii_lowercase()
                .contains("if-match: \"stable\"")
        );
    }

    #[tokio::test]
    async fn listings_page_beyond_one_thousand_and_a_new_scan_finds_earlier_keys() {
        let first = (0..1000)
            .map(|index| format!("focus/{index:04}.csv"))
            .collect::<Vec<_>>();
        let tail = vec!["focus/1000.csv".to_owned(), "focus/1001.csv".to_owned()];
        let backfill = "focus/0000-backfill.csv".to_owned();
        let (client, task) = fixture(vec![
            listing(&first, 1, Some("page-two")),
            listing(&tail, 1, None),
            listing(&tail, 1, None),
            listing(std::slice::from_ref(&backfill), 1, None),
        ])
        .await;
        let page = client.list(None, 1000).await.unwrap();
        assert_eq!(page.objects.len(), 1000);
        assert_eq!(page.next_after.as_deref(), Some("focus/0999.csv"));
        let page = client.list(page.next_after, 1000).await.unwrap();
        assert_eq!(
            page.objects
                .iter()
                .map(|object| &object.key)
                .collect::<Vec<_>>(),
            tail.iter().collect::<Vec<_>>()
        );
        assert!(page.next_after.is_none());
        assert_eq!(
            client.list(None, 1000).await.unwrap().objects[0].key,
            backfill
        );
        let requests = requests(task).await;
        let query = |request: &str| {
            let path = request
                .lines()
                .next()
                .unwrap()
                .split_whitespace()
                .nth(1)
                .unwrap();
            url::Url::parse(&format!("http://localhost{path}"))
                .unwrap()
                .query_pairs()
                .into_owned()
                .collect::<Vec<_>>()
        };
        assert!(
            query(&requests[1]).contains(&("continuation-token".to_owned(), "page-two".to_owned()))
        );
        assert!(
            query(&requests[2]).contains(&("start-after".to_owned(), "focus/0999.csv".to_owned()))
        );
        assert!(
            !query(&requests[3])
                .iter()
                .any(|(name, _)| name == "start-after")
        );
    }

    #[tokio::test]
    async fn listing_rejects_an_object_outside_the_configured_prefix() {
        let (client, task) =
            fixture(vec![listing(&["another/secret.csv".to_owned()], 1, None)]).await;
        assert!(matches!(
            client.list(None, 100).await,
            Err(super::ConnectorError::Configuration(_))
        ));
        let _ = requests(task).await;
    }

    #[tokio::test]
    async fn listing_rejects_unordered_duplicate_and_nonprogressing_keys() {
        for (keys, after) in [
            (vec!["focus/z.csv", "focus/a.csv"], None),
            (vec!["focus/a.csv", "focus/a.csv"], None),
            (vec!["focus/a.csv"], Some("focus/a.csv".to_owned())),
        ] {
            let keys = keys.into_iter().map(str::to_owned).collect::<Vec<_>>();
            let (client, task) = fixture(vec![listing(&keys, 1, None)]).await;
            assert!(matches!(
                client.list(after, 100).await,
                Err(super::ConnectorError::Configuration(_))
            ));
            let _ = requests(task).await;
        }
    }
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;

    #[test]
    fn focus_encodings_decode_without_provider_conversion_or_decimal_rounding() {
        let exact = "9007199254740993.123456789";
        let csv = format!(
            "ProviderName,BillingAccountId,BillingCurrency,BilledCost\nAWS,account,USD,{exact}\n"
        );
        assert_eq!(
            decode_object("focus.csv", csv.as_bytes().to_vec())
                .unwrap()
                .csv,
            csv
        );
        let json = format!(
            "{{\"ProviderName\":\"AWS\",\"BillingAccountId\":\"account\",\"BillingCurrency\":\"USD\",\"BilledCost\":{exact}}}\n"
        );
        for key in ["focus.jsonl", "focus.ndjson"] {
            assert!(
                decode_object(key, json.as_bytes().to_vec())
                    .unwrap()
                    .csv
                    .contains(exact)
            );
        }
        let mut joined = Vec::new();
        for piece in ["ProviderName,BillingAccountId\n", "AWS,account\n"] {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(piece.as_bytes()).unwrap();
            joined.extend(encoder.finish().unwrap());
        }
        assert_eq!(
            decode_object("focus.csv.gz", joined).unwrap().csv,
            "ProviderName,BillingAccountId\nAWS,account\n"
        );
        assert!(!supported_object("provider-native.parquet"));
        assert!(!supported_object("focus.csv.gz.zip"));
    }

    #[tokio::test]
    async fn in_memory_store_tests_listing_settling_and_conditional_download_without_tcp() {
        use chrono::TimeZone as _;
        use object_store::{ObjectStoreExt as _, PutPayload, memory::InMemory, path::Path};
        use std::sync::Arc;

        let store = Arc::new(InMemory::new());
        let csv = "ProviderName,BillingAccountId,BillingCurrency,BilledCost\nAWS,acc-1,USD,42.50\n";
        for (key, bytes) in [
            ("focus/2026-01.csv", csv.as_bytes()),
            ("focus/ignore.parquet", b"binary"),
            ("other/2026-01.csv", csv.as_bytes()),
        ] {
            let _ = store
                .put(&Path::from(key), PutPayload::from_static(bytes))
                .await
                .unwrap();
        }

        let config: super::S3SourceConfig = serde_json::from_value(serde_json::json!({
            "profile_id": "in-mem",
            "bucket": "focus-exports",
            "prefix": "focus/",
            "settle_delay_seconds": 60,
        }))
        .unwrap();
        let client = super::S3Client::from_store(store.clone(), config).unwrap();

        let page = client.list(None, 10).await.unwrap();
        assert_eq!(page.objects.len(), 2);
        assert!(page.next_after.is_none());

        let csv_obj = page
            .objects
            .iter()
            .find(|obj| obj.key == "focus/2026-01.csv")
            .unwrap();

        // Deterministic settling boundary checks via explicit clock (including sub-second future timestamps and u64::MAX delay).
        assert!(!csv_obj.is_settled_at(csv_obj.last_modified, 60));
        assert!(!csv_obj.is_settled_at(csv_obj.last_modified + chrono::Duration::seconds(59), 60));
        assert!(csv_obj.is_settled_at(csv_obj.last_modified + chrono::Duration::seconds(60), 60));
        assert!(!csv_obj.is_settled_at(
            csv_obj.last_modified - chrono::Duration::milliseconds(500),
            0,
        ));
        assert!(!csv_obj.is_settled_at(csv_obj.last_modified, u64::MAX));

        // Before settling window, test_with_clock verifies listing but skips object read probe.
        let before_settle = client
            .test_with_clock(|| csv_obj.last_modified + chrono::Duration::seconds(30))
            .await
            .unwrap();
        assert!(before_settle.list_access_verified);
        assert_eq!(before_settle.object_read_access_verified, None);

        // After settling window, test_with_clock verifies both listing and object read access.
        let after_settle = client
            .test_with_clock(|| csv_obj.last_modified + chrono::Duration::seconds(60))
            .await
            .unwrap();
        assert!(after_settle.list_access_verified);
        assert_eq!(after_settle.object_read_access_verified, Some(true));

        // Full conditional download and FOCUS decoding works in-memory.
        let decoded = client.get(csv_obj).await.unwrap();
        assert_eq!(decoded.csv, csv);

        // Overwriting the object invalidates the listed ETag precondition.
        let _ = store
            .put(
                &Path::from("focus/2026-01.csv"),
                PutPayload::from_static(b"ProviderName,BillingAccountId,BillingCurrency,BilledCost\nAWS,acc-1,USD,99.00\n"),
            )
            .await
            .unwrap();
        assert!(client.get(csv_obj).await.is_err());

        // Sanity-check fixed-timestamp settling directly on select_probe_object.
        let fixed = chrono::Utc.with_ymd_and_hms(2026, 5, 1, 12, 0, 0).unwrap();
        let unsettled = super::RemoteObject {
            key: "focus/new.csv".to_owned(),
            etag: Some("e1".to_owned()),
            version_id: None,
            size: 10,
            last_modified: fixed - chrono::Duration::seconds(10),
            revision_key: "rev1".to_owned(),
        };
        let settled = super::RemoteObject {
            key: "focus/old.csv".to_owned(),
            etag: Some("e2".to_owned()),
            version_id: None,
            size: 10,
            last_modified: fixed - chrono::Duration::seconds(60),
            revision_key: "rev2".to_owned(),
        };
        assert_eq!(
            super::select_probe_object(&[unsettled, settled], fixed, 60).map(|o| o.key.as_str()),
            Some("focus/old.csv")
        );
    }

    #[test]
    fn build_s3_store_with_env_resolves_and_validates_credentials_without_mutating_env() {
        use object_store::RetryConfig;

        let profiles = super::S3ConnectionProfiles::from_json(
            r#"[{
                "id": "prod-s3",
                "label": "Prod S3",
                "endpoint": "https://s3.example.com",
                "region": "us-east-1",
                "credentials": {
                    "type": "environment",
                    "access_key_id_env": "TEST_S3_ACCESS",
                    "secret_access_key_env": "TEST_S3_SECRET",
                    "session_token_env": "TEST_S3_TOKEN"
                }
            }]"#,
        )
        .unwrap();
        let config: super::S3SourceConfig = serde_json::from_value(serde_json::json!({
            "profile_id": "prod-s3",
            "bucket": "focus-exports",
            "prefix": "focus/",
        }))
        .unwrap();

        let build = |entries: &[(&str, &str)]| {
            super::build_s3_store_with_env(&config, &profiles, RetryConfig::default(), |name| {
                entries
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        };

        assert!(
            build(&[
                ("TEST_S3_ACCESS", "AKIAEXAMPLE"),
                ("TEST_S3_SECRET", "secret"),
                ("TEST_S3_TOKEN", "session-tok"),
            ])
            .is_ok()
        );

        // Missing or empty session token / access key must fail closed with Credentials error.
        assert!(matches!(
            build(&[
                ("TEST_S3_ACCESS", "AKIAEXAMPLE"),
                ("TEST_S3_SECRET", "secret"),
            ]),
            Err(super::ConnectorError::Credentials)
        ));
        assert!(matches!(
            build(&[
                ("TEST_S3_ACCESS", ""),
                ("TEST_S3_SECRET", "secret"),
                ("TEST_S3_TOKEN", "session-tok"),
            ]),
            Err(super::ConnectorError::Credentials)
        ));
    }
}
