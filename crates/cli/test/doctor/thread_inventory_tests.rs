
use super::*;
use codex_history::RolloutLine;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

#[tokio::test]
async fn thread_inventory_check_ok_when_rollouts_match_db() {
    let fixture = Fixture::new().await;
    let active_path = fixture.write_rollout(
        /*archived*/ false,
        "2025-01-02T10-00-00",
        "00000000-0000-0000-0000-000000000001",
    );
    let archived_path = fixture.write_rollout(
        /*archived*/ true,
        "2025-01-02T11-00-00",
        "00000000-0000-0000-0000-000000000002",
    );
    fixture
        .insert_thread_row(
            "00000000-0000-0000-0000-000000000001",
            active_path.as_path(),
            /*archived*/ false,
        )
        .await;
    fixture
        .insert_thread_row(
            "00000000-0000-0000-0000-000000000002",
            archived_path.as_path(),
            /*archived*/ true,
        )
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Ok);
    assert_eq!(check.category, CHECK_CATEGORY);
    assert_detail(&check, "rollout DB missing active rows", "0");
    assert_detail(&check, "rollout DB missing archived rows", "0");
    assert_detail(&check, "rollout DB stale rows", "0");
    assert_detail(&check, "rollout DB archive mismatches", "0");
}

#[tokio::test]
async fn thread_inventory_check_warns_for_missing_stale_and_mismatched_rows() {
    let fixture = Fixture::new().await;
    let missing_path = fixture.write_rollout(
        /*archived*/ false,
        "2025-01-02T10-00-00",
        "00000000-0000-0000-0000-000000000001",
    );
    let mismatched_path = fixture.write_rollout(
        /*archived*/ true,
        "2025-01-02T11-00-00",
        "00000000-0000-0000-0000-000000000002",
    );
    let stale_path = fixture
            .codex_home
            .path()
            .join("sessions/2025/01/02/rollout-2025-01-02T12-00-00-00000000-0000-0000-0000-000000000003.jsonl");
    fixture
        .insert_thread_row(
            "00000000-0000-0000-0000-000000000002",
            mismatched_path.as_path(),
            /*archived*/ false,
        )
        .await;
    fixture
        .insert_thread_row(
            "00000000-0000-0000-0000-000000000003",
            stale_path.as_path(),
            /*archived*/ false,
        )
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Warning);
    assert_eq!(check.issues.len(), 3);
    assert_detail(&check, "rollout DB missing active rows", "1");
    assert_detail(&check, "rollout DB stale rows", "1");
    assert_detail(&check, "rollout DB archive mismatches", "1");
    assert_eq!(check.remediation, None);
    assert!(check.issues.iter().all(|issue| {
        !issue
            .remedy
            .as_deref()
            .is_some_and(|remedy| remedy.starts_with("Restart Codex"))
    }));
    let missing_sample = check
        .details
        .iter()
        .find_map(|detail| detail.strip_prefix("rollout DB missing active sample: "))
        .expect("missing active sample");
    assert_eq!(Path::new(missing_sample), missing_path.as_path());
}

#[tokio::test]
async fn thread_inventory_check_uses_metadata_id_when_filename_and_db_disagree() {
    let fixture = Fixture::new().await;
    let filename_id = "00000000-0000-0000-0000-000000000001";
    let metadata_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000002").expect("metadata thread id");
    let path = fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", filename_id);
    let contents = std::fs::read_to_string(&path).expect("rollout file");
    let mut rollout_line =
        codex_rollout::parse_rollout_line(contents.trim()).expect("rollout line");
    let RolloutItem::SessionMeta(session_meta) = &mut rollout_line.item else {
        panic!("expected session metadata");
    };
    session_meta.meta.session_id = metadata_id.into();
    session_meta.meta.id = metadata_id;
    session_meta.meta.timestamp = "not-a-timestamp".to_string();
    let contents = serde_json::to_string(&rollout_line).expect("rollout line");
    std::fs::write(&path, format!("{contents}\n")).expect("rollout file");
    fixture
        .insert_thread_row(filename_id, path.as_path(), /*archived*/ false)
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Warning);
    assert_detail(&check, "rollout DB scan errors", "0");
    assert_detail(&check, "rollout DB missing active rows", "1");
    assert_detail(&check, "rollout DB stale rows", "0");
}

#[tokio::test]
async fn thread_inventory_check_ignores_invalid_utf8_after_session_metadata() {
    let fixture = Fixture::new().await;
    let thread_id = "00000000-0000-0000-0000-000000000001";
    let path = fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", thread_id);
    let mut contents = std::fs::read(&path).expect("rollout file");
    contents.resize(contents.len() + 128 * 1024, 0xff);
    contents.push(b'\n');
    std::fs::write(&path, contents).expect("rollout file");
    fixture
        .insert_thread_row(thread_id, path.as_path(), /*archived*/ false)
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Ok);
    assert_detail(&check, "rollout DB scan errors", "0");
    assert_detail(&check, "rollout DB missing active rows", "0");
}

#[tokio::test]
async fn thread_inventory_check_matches_compressed_rollouts_to_canonical_db_paths() {
    let fixture = Fixture::new().await;
    let active_id = "00000000-0000-0000-0000-000000000001";
    let archived_id = "00000000-0000-0000-0000-000000000002";
    let active_path =
        fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", active_id);
    let archived_path =
        fixture.write_rollout(/*archived*/ true, "2025-01-02T11-00-00", archived_id);
    compress_rollout(&active_path);
    compress_rollout(&archived_path);
    fixture
        .insert_thread_row(active_id, active_path.as_path(), /*archived*/ false)
        .await;
    fixture
        .insert_thread_row(archived_id, archived_path.as_path(), /*archived*/ true)
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Ok);
    assert_detail(&check, "rollout DB active files", "1");
    assert_detail(&check, "rollout DB archived files", "1");
    assert_detail(&check, "rollout DB scan errors", "0");
    assert_detail(&check, "rollout DB missing active rows", "0");
    assert_detail(&check, "rollout DB missing archived rows", "0");
    assert_detail(&check, "rollout DB stale rows", "0");
}

#[tokio::test]
async fn thread_inventory_check_prefers_plain_rollout_over_compressed_sibling() {
    let fixture = Fixture::new().await;
    let thread_id = "00000000-0000-0000-0000-000000000001";
    let path = fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", thread_id);
    compress_rollout(&path);
    fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", thread_id);
    fixture
        .insert_thread_row(thread_id, path.as_path(), /*archived*/ false)
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Ok);
    assert_detail(&check, "rollout DB active files", "1");
    assert_detail(&check, "rollout DB duplicate rollout thread ids", "0");
    assert_detail(&check, "rollout DB stale rows", "0");
}

#[tokio::test]
async fn thread_inventory_check_uses_compressed_metadata_id_and_legacy_filename_fallback() {
    let fixture = Fixture::new().await;
    let filename_id = "00000000-0000-0000-0000-000000000001";
    let metadata_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000002").expect("metadata thread id");
    let metadata_path =
        fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", filename_id);
    let contents = std::fs::read_to_string(&metadata_path).expect("rollout file");
    let mut rollout_line =
        codex_rollout::parse_rollout_line(contents.trim()).expect("rollout line");
    let RolloutItem::SessionMeta(session_meta) = &mut rollout_line.item else {
        panic!("expected session metadata");
    };
    session_meta.meta.session_id = metadata_id.into();
    session_meta.meta.id = metadata_id;
    let contents = serde_json::to_string(&rollout_line).expect("rollout line");
    std::fs::write(&metadata_path, format!("{contents}\n")).expect("rollout file");
    compress_rollout(&metadata_path);
    fixture
        .insert_thread_row(
            filename_id,
            metadata_path.as_path(),
            /*archived*/ false,
        )
        .await;

    let legacy_id = "00000000-0000-0000-0000-000000000003";
    let legacy_path = fixture.codex_home.path().join(format!(
        "sessions/2025/01/02/rollout-2025-01-02T11-00-00-{legacy_id}.jsonl"
    ));
    std::fs::write(
            &legacy_path,
            "{\"timestamp\":\"2025-01-02T11:00:00Z\",\"type\":\"compacted\",\"payload\":{\"message\":\"legacy history\"}}\n",
        )
        .expect("legacy rollout");
    compress_rollout(&legacy_path);
    fixture
        .insert_thread_row(legacy_id, legacy_path.as_path(), /*archived*/ false)
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Warning);
    assert_detail(&check, "rollout DB active files", "2");
    assert_detail(&check, "rollout DB malformed file names", "0");
    assert_detail(&check, "rollout DB scan errors", "0");
    assert_detail(&check, "rollout DB missing active rows", "1");
    assert_detail(&check, "rollout DB stale rows", "0");
}

#[tokio::test]
async fn thread_inventory_check_reports_corrupt_compressed_rollout_without_stale_row() {
    let fixture = Fixture::new().await;
    let thread_id = "00000000-0000-0000-0000-000000000001";
    let path = fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", thread_id);
    let compressed_path = path.with_file_name(format!(
        "{}.zst",
        path.file_name()
            .expect("rollout file name")
            .to_string_lossy()
    ));
    std::fs::write(&compressed_path, "not zstd").expect("corrupt compressed rollout");
    std::fs::remove_file(&path).expect("remove plain rollout");
    fixture
        .insert_thread_row(thread_id, path.as_path(), /*archived*/ false)
        .await;

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Warning);
    assert_detail(&check, "rollout DB scan errors", "1");
    assert_detail(&check, "rollout DB stale rows", "0");
}

#[tokio::test]
async fn thread_inventory_check_ignores_compression_temp_files() {
    let fixture = Fixture::new().await;
    let temp_path = fixture.codex_home.path().join(
            "sessions/2025/01/02/rollout-2025-01-02T10-00-00-00000000-0000-0000-0000-000000000001.jsonl.zst.compress.1.0.tmp",
        );
    std::fs::create_dir_all(temp_path.parent().expect("rollout temp parent"))
        .expect("rollout temp dir");
    std::fs::write(temp_path, "not a completed rollout").expect("rollout temp file");

    let check = thread_inventory_check_for_roots(
        fixture.codex_home.path(),
        &fixture.sqlite(),
        "test-provider",
    )
    .await;

    assert_eq!(check.status, CheckStatus::Ok);
    assert_detail(&check, "rollout DB active files", "0");
    assert_detail(&check, "rollout DB scan errors", "0");
}

#[tokio::test]
async fn thread_id_from_rollout_falls_back_for_legacy_non_meta_record() {
    let home = TempDir::new().expect("temp dir");
    let thread_id = "00000000-0000-0000-0000-000000000001";
    let valid_path = home
        .path()
        .join(format!("rollout-2025-01-02T10-00-00-{thread_id}.jsonl"));
    let malformed_path = home.path().join("rollout-not-a-valid-name.jsonl");
    let legacy_line = serde_json::json!({
        "timestamp": "2025-01-02T10:00:00Z",
        "type": "compacted",
        "payload": {"message": "legacy history"},
    });
    std::fs::write(&valid_path, format!("not-json\n{legacy_line}\n")).expect("legacy rollout");
    std::fs::write(&malformed_path, format!("{legacy_line}\n")).expect("legacy rollout");

    assert!(matches!(
        thread_id_from_rollout(&valid_path).await,
        RolloutThreadId::Id(id) if id == thread_id
    ));
    assert!(matches!(
        thread_id_from_rollout(&malformed_path).await,
        RolloutThreadId::MalformedName
    ));
}

#[tokio::test]
async fn thread_id_from_rollout_uses_metadata_after_pre_header_record() {
    let fixture = Fixture::new().await;
    let filename_id = "00000000-0000-0000-0000-000000000001";
    let metadata_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000002").expect("metadata thread id");
    let path = fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", filename_id);
    let contents = std::fs::read_to_string(&path).expect("rollout file");
    let mut rollout_line =
        codex_rollout::parse_rollout_line(contents.trim()).expect("rollout line");
    let RolloutItem::SessionMeta(session_meta) = &mut rollout_line.item else {
        panic!("expected session metadata");
    };
    session_meta.meta.session_id = metadata_id.into();
    session_meta.meta.id = metadata_id;
    let response_item = serde_json::json!({
        "timestamp": "2025-01-02T10:00:00Z",
        "type": "response_item",
        "payload": {
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "before metadata"}],
        },
    });
    let session_meta = serde_json::to_string(&rollout_line).expect("rollout line");
    std::fs::write(&path, format!("{response_item}\n{session_meta}\n")).expect("rollout file");

    assert!(matches!(
        thread_id_from_rollout(&path).await,
        RolloutThreadId::Id(id) if id == metadata_id.to_string()
    ));
}

#[tokio::test]
async fn thread_id_from_rollout_uses_metadata_at_header_line_limit() {
    let fixture = Fixture::new().await;
    let filename_id = "00000000-0000-0000-0000-000000000001";
    let metadata_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000002").expect("metadata thread id");
    let path = fixture.write_rollout(/*archived*/ false, "2025-01-02T10-00-00", filename_id);
    let contents = std::fs::read_to_string(&path).expect("rollout file");
    let mut rollout_line =
        codex_rollout::parse_rollout_line(contents.trim()).expect("rollout line");
    let RolloutItem::SessionMeta(session_meta) = &mut rollout_line.item else {
        panic!("expected session metadata");
    };
    session_meta.meta.session_id = metadata_id.into();
    session_meta.meta.id = metadata_id;
    let legacy_line = serde_json::json!({
        "timestamp": "2025-01-02T10:00:00Z",
        "type": "compacted",
        "payload": {
            "message": "legacy history",
            "replacement_history": [{
                "type": "message",
                "role": "assistant",
                "content": [{
                    "type": "output_text",
                    "text": "x".repeat(/*n*/ 1024 * 1024),
                }],
            }],
        },
    });
    let mut lines = vec![legacy_line.to_string(); MAX_ROLLOUT_HEADER_LINES - 1];
    lines.push(serde_json::to_string(&rollout_line).expect("rollout line"));
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).expect("rollout file");

    assert!(matches!(
        thread_id_from_rollout(&path).await,
        RolloutThreadId::Id(id) if id == metadata_id.to_string()
    ));
}

#[tokio::test]
async fn thread_id_from_rollout_stops_after_legacy_header_line_limit() {
    let home = TempDir::new().expect("temp dir");
    let thread_id = "00000000-0000-0000-0000-000000000001";
    let path = home
        .path()
        .join(format!("rollout-2025-01-02T10-00-00-{thread_id}.jsonl"));
    let legacy_line = serde_json::json!({
        "timestamp": "2025-01-02T10:00:00Z",
        "type": "compacted",
        "payload": {"message": "legacy history"},
    });
    let mut contents = format!(
        "{}\n",
        vec![legacy_line.to_string(); MAX_ROLLOUT_HEADER_LINES].join("\n")
    )
    .into_bytes();
    contents.extend([0xff, 0xfe, b'\n']);
    std::fs::write(&path, contents).expect("legacy rollout");

    assert!(matches!(
        thread_id_from_rollout(&path).await,
        RolloutThreadId::Id(id) if id == thread_id
    ));
}

#[tokio::test]
async fn thread_id_from_rollout_rejects_unusable_headers() {
    let home = TempDir::new().expect("temp dir");
    let empty_path = home
        .path()
        .join("rollout-2025-01-02T10-00-00-00000000-0000-0000-0000-000000000001.jsonl");
    let invalid_path = home
        .path()
        .join("rollout-2025-01-02T10-00-01-00000000-0000-0000-0000-000000000002.jsonl");
    let invalid_utf8_path = home
        .path()
        .join("rollout-2025-01-02T10-00-02-00000000-0000-0000-0000-000000000003.jsonl");
    let unknown_history_mode_path = home
        .path()
        .join("rollout-2025-01-02T10-00-03-00000000-0000-0000-0000-000000000004.jsonl");
    let missing_path = home
        .path()
        .join("rollout-2025-01-02T10-00-04-00000000-0000-0000-0000-000000000005.jsonl");
    std::fs::write(&empty_path, " \n\t\n").expect("empty rollout");
    std::fs::write(&invalid_path, "not-json\n{also-invalid}\n").expect("invalid rollout");
    std::fs::write(&invalid_utf8_path, [0xff, 0xfe, b'\n']).expect("invalid utf8 rollout");
    let unknown_history_mode = serde_json::json!({
        "timestamp": "2025-01-02T10:00:03Z",
        "type": "session_meta",
        "payload": {
            "session_id": "00000000-0000-0000-0000-000000000004",
            "id": "00000000-0000-0000-0000-000000000004",
            "timestamp": "2025-01-02T10:00:03Z",
            "cwd": ".",
            "originator": "test",
            "cli_version": "test",
            "source": "cli",
            "model_provider": "test-provider",
            "history_mode": "future",
        },
    });
    std::fs::write(
        &unknown_history_mode_path,
        format!(
            "{unknown_history_mode}\n{}\n",
            serde_json::json!({
                "timestamp": "2025-01-02T10:00:04Z",
                "type": "session_meta",
                "payload": {
                    "session_id": "00000000-0000-0000-0000-000000000005",
                    "id": "00000000-0000-0000-0000-000000000005",
                    "timestamp": "2025-01-02T10:00:04Z",
                    "cwd": ".",
                    "originator": "test",
                    "cli_version": "test",
                    "source": "cli",
                    "model_provider": "test-provider",
                },
            })
        ),
    )
    .expect("unknown history mode rollout");

    for path in [
        &empty_path,
        &invalid_path,
        &invalid_utf8_path,
        &unknown_history_mode_path,
        &missing_path,
    ] {
        assert!(
            matches!(
                thread_id_from_rollout(path).await,
                RolloutThreadId::Unusable(_)
            ),
            "{} should be unusable",
            path.display()
        );
    }
}

struct Fixture {
    codex_home: TempDir,
    sqlite_home: TempDir,
}

fn compress_rollout(path: &Path) {
    let compressed_path = path.with_file_name(format!(
        "{}.zst",
        path.file_name()
            .expect("rollout file name")
            .to_string_lossy()
    ));
    let contents = std::fs::read(path).expect("rollout file");
    let compressed =
        zstd::stream::encode_all(contents.as_slice(), /*level*/ 3).expect("compress rollout");
    std::fs::write(compressed_path, compressed).expect("compressed rollout");
    std::fs::remove_file(path).expect("remove plain rollout");
}

impl Fixture {
    async fn new() -> Self {
        let codex_home = TempDir::new().expect("codex home");
        let sqlite_home = TempDir::new().expect("sqlite home");
        let _runtime = codex_state::StateRuntime::init(
            codex_state::SqliteConfig::new_for_testing(sqlite_home.path().abs()),
            "test-provider".to_string(),
        )
        .await
        .expect("state runtime");
        Self {
            codex_home,
            sqlite_home,
        }
    }

    fn sqlite(&self) -> codex_state::SqliteConfig {
        codex_state::SqliteConfig::new_for_testing(self.sqlite_home.path().abs())
    }

    fn write_rollout(&self, archived: bool, timestamp: &str, thread_id: &str) -> PathBuf {
        let root = if archived {
            self.codex_home.path().join("archived_sessions")
        } else {
            self.codex_home.path().join("sessions/2025/01/02")
        };
        std::fs::create_dir_all(&root).expect("rollout dir");
        let path = root.join(format!("rollout-{timestamp}-{thread_id}.jsonl"));
        let parsed_thread_id = ThreadId::from_string(thread_id).expect("thread id");
        let rollout_line = RolloutLine {
            timestamp: timestamp.to_string(),
            ordinal: None,
            item: RolloutItem::SessionMeta(codex_protocol::protocol::SessionMetaLine {
                meta: codex_protocol::protocol::SessionMeta {
                    session_id: parsed_thread_id.into(),
                    id: parsed_thread_id,
                    timestamp: timestamp.to_string(),
                    cwd: self.codex_home.path().to_path_buf(),
                    originator: "test".to_string(),
                    cli_version: "test".to_string(),
                    source: SessionSource::Cli,
                    model_provider: Some("test-provider".to_string()),
                    ..Default::default()
                },
                git: None,
            }),
        };
        let contents = serde_json::to_string(&rollout_line).expect("rollout line");
        std::fs::write(&path, format!("{contents}\n")).expect("rollout file");
        path
    }

    async fn insert_thread_row(&self, id: &str, rollout_path: &Path, archived: bool) {
        let sqlite = self.sqlite();
        let pool = sqlite
            .open_read_write_pool(&sqlite.state_db_path())
            .await
            .expect("sqlite pool");
        sqlx::query(
            r#"
INSERT INTO threads (
    id,
    rollout_path,
    created_at,
    updated_at,
    source,
    model_provider,
    cwd,
    title,
    sandbox_policy,
    approval_mode,
    archived,
    archived_at
) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
        )
        .bind(id)
        .bind(rollout_path.display().to_string())
        .bind(1_i64)
        .bind(1_i64)
        .bind("cli")
        .bind("test-provider")
        .bind(self.codex_home.path().display().to_string())
        .bind("test title")
        .bind("read-only")
        .bind("on-request")
        .bind(if archived { 1_i64 } else { 0_i64 })
        .bind(archived.then_some(1_i64))
        .execute(&pool)
        .await
        .expect("insert thread row");
        pool.close().await;
    }
}

fn assert_detail(check: &DoctorCheck, label: &str, expected: &str) {
    let prefix = format!("{label}: ");
    let actual = check
        .details
        .iter()
        .find_map(|detail| detail.strip_prefix(&prefix))
        .expect("detail should exist");
    assert_eq!(actual, expected);
}

#[test]
fn source_category_coarsens_structured_sources() {
    assert_eq!(source_category("cli"), "cli");
    assert_eq!(
        source_category(r#"{"subagent":"memory_consolidation"}"#),
        "subagent:memory_consolidation"
    );
    assert_eq!(
        source_category(
            r#"{"subagent":{"thread_spawn":{"parent_thread_id":"00000000-0000-0000-0000-000000000001","depth":2}}}"#,
        ),
        "subagent:thread_spawn"
    );
}

#[test]
fn count_summary_caps_distinct_values() {
    let summary = count_summary(["a", "b", "c", "d", "e", "f", "g", "h", "i"].into_iter());

    assert_eq!(
        summary,
        "a=1, b=1, c=1, d=1, e=1, f=1, g=1, h=1, other=1 across 1 categories"
    );
}
