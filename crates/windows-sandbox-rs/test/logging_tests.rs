use super::*;

#[test]
fn preview_does_not_panic_on_utf8_boundary() {
    // Place a 4-byte emoji such that naive (byte-based) truncation would split it.
    let prefix = "x".repeat(LOG_COMMAND_PREVIEW_LIMIT - 1);
    let command = vec![format!("{prefix}😀")];
    let result = std::panic::catch_unwind(|| preview(&command));
    assert!(result.is_ok());
    let previewed = result.unwrap();
    assert!(previewed.len() <= LOG_COMMAND_PREVIEW_LIMIT);
}

#[test]
fn log_note_writes_to_daily_rolling_log() {
    let tempdir = tempfile::tempdir().expect("tempdir");

    log_note("hello daily log", Some(tempdir.path()));

    let entries = std::fs::read_dir(tempdir.path())
        .expect("read log dir")
        .collect::<Result<Vec<_>, _>>()
        .expect("read entries");
    assert_eq!(entries.len(), 1);

    let log_path = entries[0].path();
    let filename = log_path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("utf-8 filename");
    assert!(filename.starts_with("sandbox."));
    assert!(filename.ends_with(".log"));

    let log = std::fs::read_to_string(log_path).expect("read log");
    assert!(log.contains("hello daily log"));
}

#[test]
fn log_file_path_for_utc_date_matches_rolling_appender_name() {
    let date = chrono::NaiveDate::from_ymd_opt(2026, 5, 21).expect("valid date");

    assert_eq!(
        log_file_path_for_utc_date(Path::new("logs"), date),
        PathBuf::from("logs").join("sandbox.2026-05-21.log")
    );
}

#[test]
fn current_log_file_path_for_codex_home_uses_sandbox_dir() {
    let codex_home = Path::new("codex-home");

    assert_eq!(
        current_log_file_path_for_codex_home(codex_home),
        current_log_file_path(&codex_home.join(".sandbox"))
    );
}
