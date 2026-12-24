use std::io;
use std::path::Path;

use codex_file_system::CreateDirectoryOptions;
use codex_file_system::ExecutorFileSystem;
use codex_file_system::GetMetadataOptions;
use codex_file_system::ReadFileOptions;
use codex_file_system::RemoveOptions;
use codex_file_system::WriteFileOptions;
use codex_utils_path_uri::PathUri;
use similar::ChangeTag;
use similar::TextDiff;
use tokio::io::AsyncWriteExt;

use crate::FileCheckpointError;
use crate::FileCheckpointStore;
use crate::model::CanonicalFileKey;
use crate::model::FileHistoryBackup;
use crate::model::FileHistoryState;
use crate::model::SnapshotLogRecord;
use crate::model::backup_file_name;
use crate::model::now_millis;
use crate::model::validate_backup_file_name;

impl FileCheckpointStore {
    pub(super) fn resolve_backup_path(
        &self,
        backup_name: &str,
    ) -> Result<std::path::PathBuf, FileCheckpointError> {
        validate_backup_file_name(backup_name)?;
        Ok(self.thread_dir.join(backup_name).into_path_buf())
    }

    pub(super) async fn create_backup(
        &self,
        environment_id: &str,
        file_system: &dyn ExecutorFileSystem,
        path: &PathUri,
        key: &CanonicalFileKey,
        version: u32,
    ) -> Result<FileHistoryBackup, FileCheckpointError> {
        match file_system
            .get_metadata(
                path,
                GetMetadataOptions {
                    follow_symlinks: false,
                },
                /*sandbox*/ None,
            )
            .await
        {
            Ok(metadata) if metadata.is_symlink => Err(FileCheckpointError::InvalidData(format!(
                "refusing to snapshot symbolic link {path}"
            ))),
            Ok(metadata) if !metadata.is_file => Err(FileCheckpointError::InvalidData(format!(
                "refusing to snapshot non-file path {path}"
            ))),
            Ok(_) => {
                let contents = file_system
                    .read_file(
                        path,
                        ReadFileOptions {
                            follow_symlinks: false,
                        },
                        /*sandbox*/ None,
                    )
                    .await?;
                let mode = if environment_id == "local" {
                    local_file_mode(path).await
                } else {
                    None
                };
                let name = backup_file_name(key, version);
                self.write_backup_bytes(&name, &contents, mode).await?;
                Ok(FileHistoryBackup {
                    backup_file_name: Some(name),
                    version,
                    backup_time_ms: now_millis(),
                    mode,
                })
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(FileHistoryBackup {
                backup_file_name: None,
                version,
                backup_time_ms: now_millis(),
                mode: None,
            }),
            Err(err) => Err(FileCheckpointError::Io(err)),
        }
    }

    pub(super) async fn read_origin_bytes(
        &self,
        file_system: &dyn ExecutorFileSystem,
        path: &PathUri,
    ) -> Result<Option<Vec<u8>>, FileCheckpointError> {
        match file_system
            .get_metadata(
                path,
                GetMetadataOptions {
                    follow_symlinks: false,
                },
                /*sandbox*/ None,
            )
            .await
        {
            Ok(metadata) if metadata.is_symlink => Err(FileCheckpointError::InvalidData(format!(
                "refusing to inspect symbolic link {path}"
            ))),
            Ok(metadata) if !metadata.is_file => Err(FileCheckpointError::InvalidData(format!(
                "refusing to inspect non-file path {path}"
            ))),
            Ok(_) => file_system
                .read_file(
                    path,
                    ReadFileOptions {
                        follow_symlinks: false,
                    },
                    /*sandbox*/ None,
                )
                .await
                .map(Some)
                .map_err(FileCheckpointError::Io),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(FileCheckpointError::Io(err)),
        }
    }

    pub(super) async fn read_backup_bytes(
        &self,
        backup_name: Option<&str>,
    ) -> Result<Option<Vec<u8>>, FileCheckpointError> {
        let Some(backup_name) = backup_name else {
            return Ok(None);
        };
        let backup_path = self.resolve_backup_path(backup_name)?;
        match tokio::fs::read(&backup_path).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Err(
                FileCheckpointError::InvalidData(format!("backup file not found: {backup_name}")),
            ),
            Err(err) => Err(FileCheckpointError::Io(err)),
        }
    }

    pub(super) async fn check_origin_file_changed(
        &self,
        environment_id: &str,
        file_system: &dyn ExecutorFileSystem,
        path: &PathUri,
        backup: &FileHistoryBackup,
    ) -> Result<bool, FileCheckpointError> {
        let current = self.read_origin_bytes(file_system, path).await?;
        let expected = self
            .read_backup_bytes(backup.backup_file_name.as_deref())
            .await?;
        if current != expected {
            return Ok(true);
        }
        Ok(self
            .check_origin_mode_changed(environment_id, path, backup)
            .await)
    }

    pub(super) async fn check_origin_mode_changed(
        &self,
        environment_id: &str,
        path: &PathUri,
        backup: &FileHistoryBackup,
    ) -> bool {
        #[cfg(unix)]
        if environment_id == "local"
            && let Some(expected_mode) = backup.mode
            && let Some(actual_mode) = local_file_mode(path).await
            && actual_mode != expected_mode
        {
            return true;
        }
        #[cfg(not(unix))]
        let _ = (environment_id, path, backup);
        false
    }

    pub(super) async fn restore_backup(
        &self,
        environment_id: &str,
        file_system: &dyn ExecutorFileSystem,
        path: &PathUri,
        backup: &FileHistoryBackup,
    ) -> Result<(), FileCheckpointError> {
        let Some(backup_name) = backup.backup_file_name.as_deref() else {
            match file_system
                .remove(
                    path,
                    RemoveOptions {
                        recursive: false,
                        force: true,
                        follow_symlinks: false,
                    },
                    /*sandbox*/ None,
                )
                .await
            {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(FileCheckpointError::Io(err)),
            }
        };

        let contents = self
            .read_backup_bytes(Some(backup_name))
            .await?
            .ok_or_else(|| {
                FileCheckpointError::InvalidData(format!("backup file not found: {backup_name}"))
            })?;
        if let Some(parent) = path.parent() {
            file_system
                .create_directory(
                    &parent,
                    CreateDirectoryOptions {
                        recursive: true,
                        follow_symlinks: false,
                    },
                    /*sandbox*/ None,
                )
                .await?;
        }
        file_system
            .write_file(
                path,
                contents,
                WriteFileOptions {
                    follow_symlinks: false,
                },
                /*sandbox*/ None,
            )
            .await?;

        #[cfg(unix)]
        if environment_id == "local"
            && let Some(mode) = backup.mode
        {
            restore_local_file_mode(path, mode).await;
        }
        #[cfg(not(unix))]
        let _ = environment_id;
        Ok(())
    }

    async fn write_backup_bytes(
        &self,
        backup_name: &str,
        contents: &[u8],
        _mode: Option<u32>,
    ) -> Result<(), FileCheckpointError> {
        let destination = self.resolve_backup_path(backup_name)?;
        create_private_dir(self.thread_dir.as_path()).await?;
        let temporary = self
            .thread_dir
            .join(format!(".{}.tmp", uuid::Uuid::new_v4()));
        let mut options = tokio::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(temporary.as_path()).await?;
        file.write_all(contents).await?;
        file.sync_data().await?;
        drop(file);
        if let Err(err) = tokio::fs::rename(temporary.as_path(), &destination).await {
            let _ = tokio::fs::remove_file(temporary.as_path()).await;
            return Err(FileCheckpointError::Io(err));
        }
        Ok(())
    }

    pub(super) async fn append_record(
        &self,
        record: &SnapshotLogRecord,
    ) -> Result<(), FileCheckpointError> {
        create_private_dir(self.thread_dir.as_path()).await?;
        let mut encoded = serde_json::to_vec(record)
            .map_err(|err| FileCheckpointError::InvalidData(err.to_string()))?;
        encoded.push(b'\n');
        let mut options = tokio::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(self.snapshots_log_path.as_path()).await?;
        file.write_all(&encoded).await?;
        file.sync_data().await?;
        Ok(())
    }

    pub(super) fn state(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, FileHistoryState>, FileCheckpointError> {
        self.state
            .lock()
            .map_err(|_| FileCheckpointError::LockPoisoned)
    }
}

pub(super) fn load_state(contents: &str) -> Result<FileHistoryState, FileCheckpointError> {
    let mut state = FileHistoryState::default();
    let lines = contents.lines().collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record = match serde_json::from_str::<SnapshotLogRecord>(line) {
            Ok(record) => record,
            Err(_) if index + 1 == lines.len() && !contents.ends_with('\n') => break,
            Err(err) => {
                return Err(FileCheckpointError::InvalidData(format!(
                    "snapshots log line {}: {err}",
                    index + 1
                )));
            }
        };
        state.apply_record(record);
    }
    Ok(state)
}

/// Computes line insertions and deletions needed to transform `from` into `to`.
/// Returns `None` if `from` and `to` are byte-identical (including both `None`).
pub(super) fn compute_byte_diff(from: Option<&[u8]>, to: Option<&[u8]>) -> Option<(usize, usize)> {
    if from == to {
        return None;
    }
    let from_bytes = from.unwrap_or_default();
    let to_bytes = to.unwrap_or_default();
    let (Ok(from_text), Ok(to_text)) = (
        std::str::from_utf8(from_bytes),
        std::str::from_utf8(to_bytes),
    ) else {
        // Binary file changed: mark as changed with 0 line counts.
        return Some((0, 0));
    };
    let diff = TextDiff::from_lines(from_text, to_text);
    let mut insertions = 0usize;
    let mut deletions = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => insertions = insertions.saturating_add(1),
            ChangeTag::Delete => deletions = deletions.saturating_add(1),
            ChangeTag::Equal => {}
        }
    }
    Some((insertions, deletions))
}

pub(super) async fn create_private_dir(path: &Path) -> Result<(), FileCheckpointError> {
    tokio::fs::create_dir_all(path).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).await?;
    }
    Ok(())
}

#[cfg(unix)]
async fn local_file_mode(path: &PathUri) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    let local = path.as_local_path()?;
    let metadata = tokio::fs::symlink_metadata(local).await.ok()?;
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
async fn local_file_mode(_path: &PathUri) -> Option<u32> {
    None
}

#[cfg(unix)]
async fn restore_local_file_mode(path: &PathUri, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(local) = path.as_local_path() {
        let _ = tokio::fs::set_permissions(local, std::fs::Permissions::from_mode(mode)).await;
    }
}
