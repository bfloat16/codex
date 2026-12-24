use super::SqliteIntegrityCheck;
use super::StateRuntime;
use super::runtime_state_migrator;
use super::sqlite_integrity_check;
use super::test_support::test_thread_metadata;
use super::test_support::unique_temp_dir;
use crate::DB_INIT_METRIC;
use crate::DbTelemetry;
use crate::migrations::STATE_MIGRATOR;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use sqlx::SqlitePool;
use sqlx::migrate::MigrateError;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

#[derive(Default)]
struct TestTelemetry {
    counters: Mutex<Vec<MetricEvent>>,
}

#[derive(Debug, Eq, PartialEq)]
struct MetricEvent {
    name: String,
    tags: BTreeMap<String, String>,
}

impl TestTelemetry {
    fn counters(&self) -> Vec<MetricEvent> {
        self.counters
            .lock()
            .expect("telemetry lock")
            .iter()
            .map(|event| MetricEvent {
                name: event.name.clone(),
                tags: event.tags.clone(),
            })
            .collect()
    }
}

impl DbTelemetry for TestTelemetry {
    fn counter(&self, name: &str, _inc: i64, tags: &[(&str, &str)]) {
        self.counters
            .lock()
            .expect("telemetry lock")
            .push(MetricEvent {
                name: name.to_string(),
                tags: tags_to_map(tags),
            });
    }

    fn record_duration(&self, _name: &str, _duration: std::time::Duration, _tags: &[(&str, &str)]) {
    }

    fn histogram(&self, _name: &str, _value: i64, _tags: &[(&str, &str)]) {}
}

fn tags_to_map(tags: &[(&str, &str)]) -> BTreeMap<String, String> {
    tags.iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

async fn open_db_pool(path: &Path) -> SqlitePool {
    crate::SqliteConfig::new_for_testing(path.parent().unwrap_or(path).abs())
        .open_read_write_pool(path)
        .await
        .expect("open sqlite pool")
}

#[tokio::test]
async fn sqlite_integrity_check_can_be_interrupted_and_retried() {
    let codex_home = unique_temp_dir();
    tokio::fs::create_dir_all(&codex_home)
        .await
        .expect("create codex home");
    let sqlite = crate::SqliteConfig::new_for_testing(codex_home.as_path().abs());
    let path = sqlite.state_db_path();
    let pool = sqlite
        .open_read_write_pool(&path)
        .await
        .expect("open sqlite db");
    sqlx::query("CREATE TABLE sample (id INTEGER PRIMARY KEY, value INTEGER, other INTEGER)")
        .execute(&pool)
        .await
        .expect("create sample table");
    sqlx::query("CREATE UNIQUE INDEX sample_value ON sample(value)")
        .execute(&pool)
        .await
        .expect("create sample index");
    sqlx::query(
        "WITH RECURSIVE rows(id) AS (SELECT 1 UNION ALL SELECT id + 1 FROM rows WHERE id < 2048) INSERT INTO sample SELECT id, id, CASE WHEN id = 1 THEN 0 ELSE id END FROM rows",
    )
    .execute(&pool)
    .await
    .expect("populate enough rows to invoke the progress handler");
    pool.close().await;

    assert_eq!(
        sqlite_integrity_check(&sqlite, &path, Some(Instant::now()))
            .await
            .expect("interrupt integrity check"),
        SqliteIntegrityCheck::TimedOut(Vec::new()),
    );

    let result = sqlite_integrity_check(&sqlite, &path, /*deadline*/ None)
        .await
        .expect("integrity check should run");

    assert_eq!(
        result,
        SqliteIntegrityCheck::Complete(vec!["ok".to_string()])
    );

    let pool = sqlite
        .open_read_write_pool(&path)
        .await
        .expect("reopen sqlite db");
    let mut connection = pool.acquire().await.expect("acquire writer");
    // WAL readers do not wait on this writer, so use a rollback journal.
    sqlx::query("PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE")
        .execute(&mut *connection)
        .await
        .expect("hold an exclusive lock");
    let started = Instant::now();
    let result = sqlite_integrity_check(&sqlite, &path, Some(started + Duration::from_millis(50)))
        .await
        .expect("interrupt lock wait");
    let elapsed = started.elapsed();
    sqlx::query("ROLLBACK")
        .execute(&mut *connection)
        .await
        .expect("release lock");
    assert_eq!(result, SqliteIntegrityCheck::TimedOut(Vec::new()));
    assert!(elapsed < Duration::from_secs(1), "lock wait: {elapsed:?}");

    // Misdescribe one index entry so SQLite emits an error before its first progress callback.
    sqlx::query(
        "PRAGMA writable_schema=ON; UPDATE sqlite_schema SET sql='CREATE UNIQUE INDEX sample_value ON sample(other)' WHERE name='sample_value'; PRAGMA writable_schema=OFF",
    )
    .execute(&mut *connection)
    .await
    .expect("introduce an index mismatch");
    drop(connection);
    pool.close().await;
    assert_eq!(
        sqlite_integrity_check(&sqlite, &path, Some(Instant::now()))
            .await
            .expect("retain corruption before interruption"),
        SqliteIntegrityCheck::TimedOut(vec!["row 1 missing from index sample_value".to_string()]),
    );
    let _ = tokio::fs::remove_dir_all(codex_home).await;
}

#[tokio::test]
async fn open_state_sqlite_tolerates_newer_applied_migrations() {
    let codex_home = unique_temp_dir();
    tokio::fs::create_dir_all(&codex_home)
        .await
        .expect("create codex home");
    let sqlite = crate::SqliteConfig::new_for_testing(codex_home.as_path().abs());
    let state_path = sqlite.state_db_path();
    let pool = sqlite
        .open_read_write_pool(&state_path)
        .await
        .expect("open state db");
    STATE_MIGRATOR
        .run(&pool)
        .await
        .expect("apply current state schema");
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(9_999_i64)
    .bind("future migration")
    .bind(true)
    .bind(vec![1_u8, 2, 3, 4])
    .bind(1_i64)
    .execute(&pool)
    .await
    .expect("insert future migration record");
    pool.close().await;

    let strict_pool = open_db_pool(state_path.as_path()).await;
    let strict_err = STATE_MIGRATOR
        .run(&strict_pool)
        .await
        .expect_err("strict migrator should reject newer applied migrations");
    assert!(matches!(strict_err, MigrateError::VersionMissing(9_999)));
    strict_pool.close().await;

    let tolerant_migrator = runtime_state_migrator();
    let tolerant_pool = sqlite
        .open_state_db(&tolerant_migrator, /*telemetry_override*/ None)
        .await
        .expect("runtime migrator should tolerate newer applied migrations");
    tolerant_pool.close().await;

    let _ = tokio::fs::remove_dir_all(codex_home).await;
}

#[tokio::test]
async fn init_records_successful_sqlite_init_phases_to_explicit_telemetry() {
    let codex_home = unique_temp_dir();
    let telemetry = TestTelemetry::default();

    let runtime = StateRuntime::init_with_telemetry_for_tests(
        crate::SqliteConfig::new_for_testing(codex_home.as_path().abs()),
        "test-provider".to_string(),
        &telemetry,
    )
    .await
    .expect("state runtime should initialize");

    let phases = telemetry
        .counters()
        .into_iter()
        .filter(|event| event.name == DB_INIT_METRIC)
        .filter(|event| event.tags.get("status").map(String::as_str) == Some("success"))
        .filter_map(|event| event.tags.get("phase").cloned())
        .collect::<BTreeSet<_>>();
    let expected = [
        "open_state",
        "migrate_state",
        "open_logs",
        "migrate_logs",
        "open_goals",
        "migrate_goals",
        "open_memories",
        "migrate_memories",
        "open_queue",
        "migrate_queue",
        "ensure_backfill_state",
        "post_init_query",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<BTreeSet<_>>();
    assert_eq!(phases, expected);

    runtime.close().await;
    let _ = tokio::fs::remove_dir_all(codex_home).await;
}

#[tokio::test]
async fn init_restores_independent_thread_timestamp_maxima() {
    let codex_home = unique_temp_dir();
    let sqlite = crate::SqliteConfig::new_for_testing(codex_home.as_path().abs());
    let runtime = StateRuntime::init(sqlite.clone(), "test-provider".to_string())
        .await
        .expect("state runtime should initialize");

    for (thread_id, updated_at_ms, recency_at_ms) in [
        ("00000000-0000-0000-0000-000000000101", 3_000, 1_000),
        ("00000000-0000-0000-0000-000000000102", 1_000, 4_000),
    ] {
        let thread_id = ThreadId::from_string(thread_id).expect("valid thread id");
        runtime
            .upsert_thread(&test_thread_metadata(
                &codex_home,
                thread_id,
                codex_home.clone(),
            ))
            .await
            .expect("thread should be stored");
        sqlx::query("UPDATE threads SET updated_at_ms = ?, recency_at_ms = ? WHERE id = ?")
            .bind(updated_at_ms)
            .bind(recency_at_ms)
            .bind(thread_id.to_string())
            .execute(runtime.pool.as_ref())
            .await
            .expect("thread timestamps should be updated");
    }

    runtime.close().await;
    drop(runtime);

    let runtime = StateRuntime::init(sqlite, "test-provider".to_string())
        .await
        .expect("state runtime should restore thread timestamps");
    assert_eq!(
        (
            runtime.thread_updated_at_millis.load(Ordering::Relaxed),
            runtime.thread_recency_at_millis.load(Ordering::Relaxed),
        ),
        (3_000, 4_000)
    );

    runtime.close().await;
    let _ = tokio::fs::remove_dir_all(codex_home).await;
}
