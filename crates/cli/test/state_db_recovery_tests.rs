use super::*;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use std::path::PathBuf;
use tempfile::TempDir;

#[tokio::test]
async fn backup_backs_up_only_failed_database_file() -> std::io::Result<()> {
    let temp_dir = TempDir::new()?;
    let sqlite = codex_state::SqliteConfig::new_for_testing(temp_dir.path().abs());
    let state_path = sqlite.state_db_path();
    let failed_db_path = sqlite.logs_db_path();
    tokio::fs::write(state_path.as_path(), b"state").await?;
    tokio::fs::write(failed_db_path.as_path(), b"logs").await?;

    let startup_error =
        LocalStateDbStartupError::new(failed_db_path.clone(), "corrupt".to_string());
    let backups = backup_files_for_fresh_start(&startup_error).await?;

    assert_eq!(
        backups
            .iter()
            .map(|backup| &backup.original_path)
            .collect::<Vec<_>>(),
        vec![&failed_db_path]
    );
    assert!(!tokio::fs::try_exists(failed_db_path.as_path()).await?);
    assert!(tokio::fs::try_exists(state_path.as_path()).await?);
    assert!(tokio::fs::try_exists(backups[0].backup_path.as_path()).await?);
    Ok(())
}

#[tokio::test]
async fn backup_replaces_blocking_sqlite_home_file() -> std::io::Result<()> {
    let temp_dir = TempDir::new()?;
    let sqlite_home = temp_dir.path().join("sqlite-home");
    tokio::fs::write(sqlite_home.as_path(), b"not-a-directory").await?;
    let sqlite = codex_state::SqliteConfig::new_for_testing(sqlite_home.as_path().abs());
    let startup_error =
        LocalStateDbStartupError::new(sqlite.state_db_path(), "File exists".to_string());

    assert!(is_auto_backup_recoverable(&startup_error));
    let backups = backup_files_for_fresh_start(&startup_error).await?;

    assert_eq!(backups.len(), 1);
    assert!(tokio::fs::metadata(sqlite_home.as_path()).await?.is_dir());
    assert!(tokio::fs::try_exists(backups[0].backup_path.as_path()).await?);
    Ok(())
}

#[test]
fn backup_folder_uses_parent_of_first_backup_path() {
    let backups = vec![RuntimeDbBackup {
        original_path: PathBuf::from("/tmp/state_5.sqlite"),
        backup_path: PathBuf::from("/tmp/db-backups/sqlite-1-0/state_5.sqlite"),
    }];

    assert_eq!(
        backup_folder(&backups),
        Some(Path::new("/tmp/db-backups/sqlite-1-0"))
    );
}
