//! Shared test utilities for CostTorch integration tests.
//!
//! Migrates a template once per supervised test run and clones it for two isolation strategies:
//!
//! - **[`test_pool`]** — returns a pool to the shared migrated database.
//!   Each test begins its own transaction via `pool.begin()`, seeds data,
//!   runs queries, and the transaction rolls back on drop. This provides
//!   parallel isolation with one shared database per test binary.
//!
//! - **[`setup_pool`]** — creates a per-test database from a pre-migrated
//!   template. Used for tests that need their own `PgPool`, such as API tests
//!   that pass the pool to an Axum router.
//!
//! # Usage (transaction-based — preferred)
//!
//! ```rust,ignore
//! use costtorch_test_utils::test_pool;
//!
//! #[tokio::test]
//! #[ignore = "requires PostgreSQL database"]
//! async fn my_test() {
//!     let pool = test_pool().await;
//!     let mut tx = pool.begin().await;
//!
//!     seed_cost_lines(&mut tx, &records).await;
//!     let rows = execute_query(&mut tx, &spec, &dims).await;
//!
//!     assert_eq!(rows.len(), 3);
//!     // tx rolls back on drop — database stays clean
//! }
//! ```
//!
//! # Usage (template-based — for API tests)
//!
//! ```rust,ignore
//! use costtorch_test_utils::setup_pool;
//!
//! #[tokio::test]
//! #[ignore = "requires PostgreSQL database"]
//! async fn my_api_test() {
//!     let pool = setup_pool("my_api_test").await;
//!     let mut app = api_router(AppState::new(pool));
//!     // ...
//! }
//! ```
//!
//! # Configuration
//!
//! Set `DATABASE_URL` to point to a `PostgreSQL` instance with `CREATEDB` privileges.
//! Default: `postgres://costtorch:costtorch@localhost:5433/postgres`

pub mod fixtures;
pub mod helpers;

use sqlx::{Connection, PgConnection, PgPool, postgres::PgPoolOptions};
use std::sync::LazyLock;
use tokio::sync::{Mutex, OnceCell};

/// Default database URL for tests.
const DEFAULT_DATABASE_URL: &str = "postgres://costtorch:costtorch@localhost:5433/postgres";

static RUN_DB_PREFIX: LazyLock<String> = LazyLock::new(|| {
    let run = std::env::var("COSTTORCH_TEST_RUN_ID")
        .unwrap_or_else(|_| uuid::Uuid::new_v4().simple().to_string()[..16].to_string());
    assert!(
        run.len() == 16 && run.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "COSTTORCH_TEST_RUN_ID must be exactly 16 hexadecimal characters"
    );
    format!("costtorch_test_{run}")
});

static TEMPLATE_DB_NAME: LazyLock<String> =
    LazyLock::new(|| format!("{}_template", *RUN_DB_PREFIX));

static PROCESS_DB_PREFIX: LazyLock<String> = LazyLock::new(|| {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    format!("{}_{}", *RUN_DB_PREFIX, &nonce[..8])
});

fn isolated_database_name(label: &str) -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let prefix = format!("{}_{sequence:x}_", *PROCESS_DB_PREFIX);
    let suffix: String = label
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .take(63 - prefix.len())
        .collect();
    format!("{prefix}{suffix}")
}

// ── Persistent runtime for pool initialization ──────────────────────
//
// `#[tokio::test]` creates a per-test runtime that is dropped when the
// test completes.  sqlx `PgPool` spawns background tasks on the runtime
// it was created on, so a pool created inside one test's runtime becomes
// unusable after that test finishes and its runtime shuts down.
//
// We solve this by maintaining a process-wide, multi-threaded runtime
// that is never dropped.  All pool initialization happens on this runtime
// via `LONG_LIVED_RUNTIME.spawn()` so background connection-management
// tasks survive across all tests.

static LONG_LIVED_RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("Failed to create long-lived test runtime")
});

// ── Shared pool (transaction-based isolation) ───────────────────────

/// Get a migrated database shared by the rollback-isolated tests in this binary.
///
/// Begin a transaction for each test so seeded rows disappear when the test ends.
///
/// ```rust,ignore
/// let pool = test_pool().await;
/// let mut tx = pool.begin().await?;
/// // Seed and query through tx. Dropping it rolls back the changes.
/// ```
///
/// # Panics
///
/// Panics if the database cannot be created, migrated, or connected to.
pub async fn test_pool() -> PgPool {
    static SHARED_POOL: OnceCell<PgPool> = OnceCell::const_new();
    SHARED_POOL
        .get_or_init(|| {
            // SQLx opens additional sockets on the acquiring test's runtime.
            // Don't lend them to another test that may outlive that runtime.
            let options = PgPoolOptions::new().after_release(|_, _| Box::pin(async { Ok(false) }));
            create_pool("shared", options)
        })
        .await
        .clone()
}

/// Create an isolated database from the run's migrated template.
///
/// Use this for tests that commit writes or pass a pool to an API router.
///
/// # Panics
///
/// Panics for an invalid label or if the database cannot be prepared.
pub async fn setup_pool(test_name: &str) -> PgPool {
    create_pool(test_name, PgPoolOptions::new()).await
}

async fn create_pool(test_name: &str, options: PgPoolOptions) -> PgPool {
    assert!(
        is_safe_identifier(test_name),
        "test_name must be a safe identifier (alphanumeric + underscore): got '{test_name}'"
    );
    let db_name = isolated_database_name(test_name);
    LONG_LIVED_RUNTIME
        .spawn(async move {
            static ADMIN: OnceCell<Mutex<PgConnection>> = OnceCell::const_new();
            let base_url =
                std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DATABASE_URL.to_string());
            let admin = ADMIN
                .get_or_init(|| async {
                    ensure_template(&base_url).await;
                    Mutex::new(
                        PgConnection::connect(&base_url)
                            .await
                            .expect("Failed to connect to PostgreSQL for database cloning"),
                    )
                })
                .await;

            // A clone waits its turn even when the CI disk is busy. Using a
            // one-connection pool here would time out tests still in this queue.
            let template = &*TEMPLATE_DB_NAME;
            let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE DATABASE \"{db_name}\" TEMPLATE \"{template}\""
            )))
            .execute(&mut *admin.lock().await)
            .await
            .unwrap_or_else(|e| panic!("Failed to clone '{db_name}' from '{template}': {e}"));

            options
                .connect(&make_db_url(&base_url, &db_name))
                .await
                .unwrap_or_else(|e| panic!("Failed to connect to test database '{db_name}': {e}"))
        })
        .await
        .expect("Pool creation task panicked")
}

async fn ensure_template(base_url: &str) {
    let template = &*TEMPLATE_DB_NAME;
    // A dedicated session holds this lock across CREATE DATABASE and migration.
    // Disconnecting (including after a panic or process exit) releases it.
    let mut admin = PgConnection::connect(base_url)
        .await
        .expect("Failed to connect to PostgreSQL. Is it running?");
    let _ = sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
        .bind(template)
        .execute(&mut admin)
        .await
        .expect("Failed to lock run template");
    let ready: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_database WHERE datname = $1)")
            .bind(template)
            .fetch_one(&mut admin)
            .await
            .expect("Failed to check run template");
    if !ready {
        // Publish only after migration and disconnect. A failed attempt leaves
        // a private scratch database for the supervisor's run-scoped cleanup.
        let scratch = isolated_database_name("migrating");
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE \"{scratch}\""
        )))
        .execute(&mut admin)
        .await
        .expect("Failed to create template database");
        let pool = PgPool::connect(&make_db_url(base_url, &scratch))
            .await
            .expect("Failed to connect to template database");
        sqlx::migrate!("../../migrations")
            .run(&pool)
            .await
            .expect("Failed to migrate template database");
        pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE \"{scratch}\" RENAME TO \"{template}\""
        )))
        .execute(&mut admin)
        .await
        .expect("Failed to publish migrated template");
    }
    admin
        .close()
        .await
        .expect("Failed to close template lock session");
}

/// Validate that a test name is safe for use in a SQL identifier.
fn is_safe_identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Return the sensitive connection URI for a database owned by this test process.
///
/// Pass this through a subprocess environment, never command-line arguments or logs.
///
/// # Panics
///
/// Panics if the requested database does not belong to this process.
pub fn test_database_url(database_name: &str) -> String {
    assert!(
        database_name.starts_with(&format!("{}_", *PROCESS_DB_PREFIX))
            && is_safe_identifier(database_name),
        "requested database is not owned by this test process"
    );
    let base = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DATABASE_URL.to_string());
    make_db_url(&base, database_name)
}

/// Build a database URL from a base URL and database name.
fn make_db_url(base_url: &str, db_name: &str) -> String {
    let mut url = url::Url::parse(base_url).expect("Invalid PostgreSQL connection URI");
    url.set_path(db_name);
    // SQLx gives the dbname query parameter precedence over the path. Retain
    // connection options while ensuring cloned databases receive every write.
    if url.query_pairs().any(|(name, _)| name == "dbname") {
        let options: Vec<_> = url
            .query_pairs()
            .into_owned()
            .filter(|(name, _)| name != "dbname")
            .collect();
        url.set_query(None);
        if !options.is_empty() {
            let _ = url.query_pairs_mut().extend_pairs(options);
        }
    }
    url.into()
}

// ── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires PostgreSQL database"]
    async fn repeated_names_do_not_destroy_an_existing_test_database() {
        let first = setup_pool("isolation_repeat").await;
        let _ = sqlx::query("CREATE TABLE isolation_marker (value INTEGER)")
            .execute(&first)
            .await
            .unwrap();
        let _ = sqlx::query("INSERT INTO isolation_marker VALUES (42)")
            .execute(&first)
            .await
            .unwrap();
        let second = setup_pool("isolation_repeat").await;
        let first_name: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&first)
            .await
            .unwrap();
        let second_name: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&second)
            .await
            .unwrap();
        assert_ne!(first_name, second_name);
        let second_is_clean: bool =
            sqlx::query_scalar("SELECT to_regclass('isolation_marker') IS NULL")
                .fetch_one(&second)
                .await
                .unwrap();
        assert!(second_is_clean);
        let value: i32 = sqlx::query_scalar("SELECT value FROM isolation_marker")
            .fetch_one(&first)
            .await
            .unwrap();
        assert_eq!(value, 42);
        first.close().await;
        second.close().await;
    }

    #[test]
    fn database_names_are_unique_safe_and_not_truncated_by_postgres() {
        let label = "very_long_test_name".repeat(10);
        let first = isolated_database_name(&label);
        let second = isolated_database_name(&label);
        assert_ne!(first, second);
        assert!(is_safe_identifier(&first));
        assert!(first.len() <= 63);
    }

    #[test]
    fn test_safe_identifier_allows_valid() {
        assert!(is_safe_identifier("my_test"));
        assert!(is_safe_identifier("a"));
        assert!(is_safe_identifier("_private"));
        assert!(is_safe_identifier("Test123"));
    }

    #[test]
    fn test_safe_identifier_rejects_invalid() {
        assert!(!is_safe_identifier(""));
        assert!(!is_safe_identifier("1starts_with_digit"));
        assert!(!is_safe_identifier("has space"));
        assert!(!is_safe_identifier("has-dash"));
        assert!(!is_safe_identifier("has.dot"));
        assert!(!is_safe_identifier("'; DROP TABLE --"));
    }

    #[test]
    fn clone_url_cannot_be_redirected_to_the_admin_database() {
        assert_eq!(
            make_db_url(
                "postgres://u:p@h/old?%64bname=admin&sslmode=require&dbname=other",
                "isolated"
            ),
            "postgres://u:p@h/isolated?sslmode=require"
        );
    }

    #[test]
    fn test_make_db_url() {
        assert_eq!(
            make_db_url(
                "postgres://u:p@h:5432/old?sslmode=require&options=-c%20search_path%3Dpublic",
                "new"
            ),
            "postgres://u:p@h:5432/new?sslmode=require&options=-c%20search_path%3Dpublic"
        );
        assert_eq!(
            make_db_url("postgres://u:p@h:5432/costtorch_test", "my_db"),
            "postgres://u:p@h:5432/my_db"
        );
        assert_eq!(
            make_db_url("postgres://u:p@h:5432", "my_db"),
            "postgres://u:p@h:5432/my_db"
        );
    }
}
