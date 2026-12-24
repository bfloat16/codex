use super::*;
use pretty_assertions::assert_eq;
use std::ffi::OsString;

#[test]
fn log_level_threshold_includes_more_severe_levels() {
    assert_eq!(
        LogLevelThreshold::Warn.levels_upper(),
        vec!["WARN".to_string(), "ERROR".to_string()]
    );
    assert_eq!(
        LogLevelThreshold::Trace.levels_upper(),
        vec![
            "TRACE".to_string(),
            "DEBUG".to_string(),
            "INFO".to_string(),
            "WARN".to_string(),
            "ERROR".to_string(),
        ]
    );
}

#[test]
fn log_level_rejects_aliases_and_unknown_values() {
    assert!(Args::try_parse_from(["codex-state-logs", "--level", "warning"]).is_err());
    assert!(Args::try_parse_from(["codex-state-logs", "--level", "err"]).is_err());
    assert!(Args::try_parse_from(["codex-state-logs", "--level", "warn,error"]).is_err());
}

#[test]
fn log_level_accepts_canonical_values_case_insensitively() {
    let args = Args::try_parse_from(["codex-state-logs", "--level", "WARN"])
        .expect("parse uppercase log level");

    assert_eq!(args.level, Some(LogLevelThreshold::Warn));
}

/// Explicit database selection must not parse an overridden Codex home.
#[tokio::test]
async fn direct_db_skips_codex_home_config() {
    let codex_home = tempfile::tempdir().expect("create Codex home");
    std::fs::write(codex_home.path().join("config.toml"), "model = [")
        .expect("write invalid config");
    let sqlite_home = tempfile::tempdir().expect("create SQLite home");
    let db_path = sqlite_home.path().join("logs_2.sqlite");
    let args = Args::try_parse_from([
        OsString::from("codex-state-logs"),
        OsString::from("--codex-home"),
        codex_home.path().as_os_str().to_owned(),
        OsString::from("--db"),
        db_path.as_os_str().to_owned(),
    ])
    .expect("parse arguments");

    let sqlite = resolve_sqlite_config(&args)
        .await
        .expect("resolve SQLite config");

    assert_eq!(sqlite.logs_db_path(), db_path);
}

/// Direct database selection must preserve native path bytes.
#[cfg(unix)]
#[tokio::test]
async fn direct_db_preserves_non_utf8_path() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::ffi::OsStringExt;

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let mut db_path = temp_dir.path().as_os_str().as_bytes().to_vec();
    db_path.extend_from_slice(b"/non-utf8-\xff/logs_2.sqlite");
    let db_path = PathBuf::from(OsString::from_vec(db_path));
    let args = Args::try_parse_from([
        OsString::from("codex-state-logs"),
        OsString::from("--db"),
        db_path.as_os_str().to_owned(),
    ])
    .expect("parse arguments");

    let sqlite = resolve_sqlite_config(&args)
        .await
        .expect("resolve SQLite config");

    assert_eq!(sqlite.logs_db_path(), db_path);
}
