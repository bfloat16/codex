use std::collections::BTreeMap;
use std::collections::HashSet;
use std::io;

use codex_file_system::ExecutorFileSystem;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use tracing::warn;

use crate::CheckpointDiffSummary;
use crate::FileCheckpointError;
use crate::FileCheckpointStore;
use crate::FileDiffEntry;
use crate::FileDiffStats;
use crate::FileRewindFailure;
use crate::FileRewindOutcome;
use crate::FileSystemsByEnvironment;
#[cfg(test)]
use crate::model::CanonicalFileKey;
use crate::model::FileHistorySnapshot;
use crate::model::FileHistoryState;
use crate::model::SnapshotLogRecord;
use crate::model::TrackedFileBackup;
use crate::model::canonical_file_key;
use crate::model::change_kind_for_restore;
use crate::model::now_millis;
use crate::model::validate_backup_file_name;
use crate::storage::compute_byte_diff;
use crate::storage::create_private_dir;
use crate::storage::load_state;

const FILE_HISTORY_DIR: &str = "file-history";
const SNAPSHOTS_LOG_FILE: &str = "snapshots.jsonl";

impl FileCheckpointStore {
    pub async fn open(
        codex_home: &AbsolutePathBuf,
        thread_id: ThreadId,
    ) -> Result<Self, FileCheckpointError> {
        let thread_dir = codex_home
            .join(FILE_HISTORY_DIR)
            .join(thread_id.to_string());
        let snapshots_log_path = thread_dir.join(SNAPSHOTS_LOG_FILE);
        let state = match tokio::fs::read_to_string(snapshots_log_path.as_path()).await {
            Ok(contents) => load_state(&contents),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(FileHistoryState::default()),
            Err(err) => Err(FileCheckpointError::Io(err)),
        }?;
        Ok(Self {
            thread_dir,
            snapshots_log_path,
            state: std::sync::Mutex::new(state),
            operation_lock: Semaphore::new(/*permits*/ 1),
        })
    }

    /// Creates an immutable snapshot for `checkpoint_id` covering all currently tracked files.
    ///
    /// Matches Claude Code's `fileHistoryMakeSnapshot`:
    /// - Reuses the latest backup when a tracked file has not changed.
    /// - Creates `v(n+1)` when a tracked file changed or `None` if it was deleted.
    /// - Idempotent if `checkpoint_id` is already the most recent snapshot.
    pub async fn make_snapshot(
        &self,
        checkpoint_id: &str,
        file_systems: &FileSystemsByEnvironment,
    ) -> Result<(), FileCheckpointError> {
        let _permit = self
            .operation_lock
            .acquire()
            .await
            .map_err(|_| FileCheckpointError::OperationLockClosed)?;

        let (already_latest, tracked_files, latest_snapshot) = {
            let state = self.state()?;
            let already_latest = state
                .snapshots
                .last()
                .is_some_and(|snapshot| snapshot.checkpoint_id == checkpoint_id);
            (
                already_latest,
                state.tracked_files.clone(),
                state.snapshots.last().cloned(),
            )
        };
        if already_latest {
            return Ok(());
        }

        let mut tracked_file_backups = BTreeMap::new();
        if let Some(previous) = latest_snapshot {
            for (key, descriptor) in tracked_files {
                let latest_entry = previous.tracked_file_backups.get(&key);
                let Some(file_system) = file_systems.get(&descriptor.environment_id) else {
                    if let Some(entry) = latest_entry {
                        tracked_file_backups.insert(key, entry.clone());
                    }
                    continue;
                };
                let Some(path_uri) = descriptor.path.to_inferred_path_uri() else {
                    if let Some(entry) = latest_entry {
                        tracked_file_backups.insert(key, entry.clone());
                    }
                    continue;
                };
                let next_version = latest_entry.map_or(1, |entry| entry.backup.version + 1);
                if let Some(entry) = latest_entry {
                    match self
                        .check_origin_file_changed(
                            &descriptor.environment_id,
                            file_system.as_ref(),
                            &path_uri,
                            &entry.backup,
                        )
                        .await
                    {
                        Ok(false) => {
                            tracked_file_backups.insert(key, entry.clone());
                            continue;
                        }
                        Ok(true) => {}
                        Err(err) => {
                            warn!(
                                path = descriptor.path.as_str(),
                                error = %err,
                                "failed to inspect tracked file for snapshot; preserving prior backup"
                            );
                            tracked_file_backups.insert(key, entry.clone());
                            continue;
                        }
                    }
                }
                match self
                    .create_backup(
                        &descriptor.environment_id,
                        file_system.as_ref(),
                        &path_uri,
                        &key,
                        next_version,
                    )
                    .await
                {
                    Ok(backup) => {
                        tracked_file_backups.insert(
                            key,
                            TrackedFileBackup {
                                environment_id: descriptor.environment_id,
                                path: descriptor.path,
                                backup,
                            },
                        );
                    }
                    Err(err) => {
                        warn!(
                            path = descriptor.path.as_str(),
                            error = %err,
                            "failed to create file history backup for snapshot"
                        );
                        if let Some(entry) = latest_entry {
                            tracked_file_backups.insert(key, entry.clone());
                        }
                    }
                }
            }
        }

        let record = SnapshotLogRecord {
            checkpoint_id: checkpoint_id.to_string(),
            snapshot: FileHistorySnapshot {
                checkpoint_id: checkpoint_id.to_string(),
                tracked_file_backups,
                timestamp_ms: now_millis(),
            },
            is_snapshot_update: false,
        };
        self.append_record(&record).await?;
        self.state()?.apply_record(record);
        Ok(())
    }

    /// Retroactively backs up pre-edit (`v1`) contents of files about to be created/modified if
    /// they are not yet tracked in the most recent snapshot.
    ///
    /// Matches Claude Code's `fileHistoryTrackEdit`:
    /// - Never overwrites an existing entry in the latest snapshot (preserving `v1`).
    /// - Processes every path independently so a single invalid path (e.g. symlink) never blocks
    ///   tracking the rest of a multi-file patch.
    pub async fn track_edit(
        &self,
        checkpoint_id: &str,
        environment_id: &str,
        file_system: &dyn ExecutorFileSystem,
        paths: &[PathUri],
    ) -> Result<(), FileCheckpointError> {
        let _permit = self
            .operation_lock
            .acquire()
            .await
            .map_err(|_| FileCheckpointError::OperationLockClosed)?;

        // Ensure a base snapshot exists for `checkpoint_id` even if `make_snapshot` was skipped
        // or failed for this turn, carrying forward existing tracked entries so earlier turns are
        // never mutated by a newer turn's `track_edit`.
        let needs_turn_snapshot = self
            .state()?
            .snapshots
            .last()
            .is_none_or(|snapshot| snapshot.checkpoint_id != checkpoint_id);
        if needs_turn_snapshot {
            let carried_backups = self
                .state()?
                .snapshots
                .last()
                .map(|snapshot| snapshot.tracked_file_backups.clone())
                .unwrap_or_default();
            let base_record = SnapshotLogRecord {
                checkpoint_id: checkpoint_id.to_string(),
                snapshot: FileHistorySnapshot {
                    checkpoint_id: checkpoint_id.to_string(),
                    tracked_file_backups: carried_backups,
                    timestamp_ms: now_millis(),
                },
                is_snapshot_update: false,
            };
            self.append_record(&base_record).await?;
            self.state()?.apply_record(base_record);
        }

        let mut updated_snapshot = {
            let state = self.state()?;
            state.snapshots.last().cloned()
        };
        let Some(ref mut snapshot) = updated_snapshot else {
            return Ok(());
        };

        let mut changed = false;
        for path in paths {
            let (key, display_path) = match canonical_file_key(environment_id, path) {
                Ok(resolved) => resolved,
                Err(err) => {
                    warn!(path = %path, error = %err, "skipping file history track_edit for unresolvable path");
                    continue;
                }
            };
            if snapshot.tracked_file_backups.contains_key(&key) {
                continue;
            }
            match self
                .create_backup(environment_id, file_system, path, &key, /*version*/ 1)
                .await
            {
                Ok(backup) => {
                    snapshot.tracked_file_backups.insert(
                        key,
                        TrackedFileBackup {
                            environment_id: environment_id.to_string(),
                            path: display_path,
                            backup,
                        },
                    );
                    changed = true;
                }
                Err(err) => {
                    warn!(
                        path = %path,
                        error = %err,
                        "failed to capture pre-edit file history backup; continuing remaining paths"
                    );
                }
            }
        }

        if changed {
            let record = SnapshotLogRecord {
                checkpoint_id: snapshot.checkpoint_id.clone(),
                snapshot: snapshot.clone(),
                is_snapshot_update: true,
            };
            self.append_record(&record).await?;
            self.state()?.apply_record(record);
        }
        Ok(())
    }

    pub fn can_restore(&self, checkpoint_id: &str) -> bool {
        self.state()
            .is_ok_and(|state| state.find_snapshot(checkpoint_id).is_some())
    }

    /// Clears all snapshots in memory and removes the persisted snapshot log at a compaction
    /// boundary so pre-compaction file checkpoints cannot be restored and are not loaded on resume.
    pub async fn prune_all_snapshots(&self) -> Result<(), FileCheckpointError> {
        let _permit = self
            .operation_lock
            .acquire()
            .await
            .map_err(|_| FileCheckpointError::OperationLockClosed)?;

        {
            let mut state = self.state()?;
            state.snapshots.clear();
            state.tracked_files.clear();
            state.snapshot_sequence = 0;
        }

        match tokio::fs::remove_file(self.snapshots_log_path.as_path()).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(FileCheckpointError::Io(err)),
        }
    }

    /// Drops any in-memory snapshots whose checkpoint IDs are not in `surviving_ids`.
    ///
    /// Used on cold resume after a compaction boundary so pre-compaction snapshots from older
    /// logs cannot be restored.
    pub fn retain_in_memory_snapshots(
        &self,
        surviving_ids: &std::collections::HashSet<String>,
    ) -> Result<(), FileCheckpointError> {
        let mut state = self.state()?;
        state
            .snapshots
            .retain(|snapshot| surviving_ids.contains(&snapshot.checkpoint_id));
        if state.snapshots.is_empty() {
            state.tracked_files.clear();
        }
        Ok(())
    }

    /// Computes diff stats describing what files and lines would change if rewinding from the
    /// current filesystem state to `checkpoint_id`.
    pub async fn diff_stats(
        &self,
        checkpoint_id: &str,
        file_systems: &FileSystemsByEnvironment,
    ) -> Result<FileDiffStats, FileCheckpointError> {
        let _permit = self
            .operation_lock
            .acquire()
            .await
            .map_err(|_| FileCheckpointError::OperationLockClosed)?;

        let (tracked_files, target_snapshot, state_clone) = {
            let state = self.state()?;
            let Some(target) = state.find_snapshot(checkpoint_id).cloned() else {
                return Ok(FileDiffStats::default());
            };
            (state.tracked_files.clone(), target, state.clone())
        };

        let mut files = Vec::new();
        let mut total_insertions = 0usize;
        let mut total_deletions = 0usize;

        for (key, descriptor) in tracked_files {
            let Some(target_entry) = state_clone.resolve_target_backup(&target_snapshot, &key)
            else {
                continue;
            };
            let Some(file_system) = file_systems.get(&descriptor.environment_id) else {
                continue;
            };
            let Some(path_uri) = descriptor.path.to_inferred_path_uri() else {
                continue;
            };

            let current_bytes = match self
                .read_origin_bytes(file_system.as_ref(), &path_uri)
                .await
            {
                Ok(bytes) => bytes,
                Err(err) => {
                    warn!(path = descriptor.path.as_str(), error = %err, "failed to read file for rewind diff");
                    continue;
                }
            };
            let target_bytes = match self
                .read_backup_bytes(target_entry.backup.backup_file_name.as_deref())
                .await
            {
                Ok(bytes) => bytes,
                Err(err) => {
                    warn!(path = descriptor.path.as_str(), error = %err, "failed to read backup for rewind diff");
                    continue;
                }
            };

            let Some((insertions, deletions)) =
                compute_byte_diff(current_bytes.as_deref(), target_bytes.as_deref())
            else {
                continue;
            };
            total_insertions = total_insertions.saturating_add(insertions);
            total_deletions = total_deletions.saturating_add(deletions);
            files.push(FileDiffEntry {
                environment_id: descriptor.environment_id,
                path: descriptor.path,
                change_kind: change_kind_for_restore(
                    current_bytes.is_some(),
                    target_bytes.is_some(),
                ),
                insertions,
                deletions,
            });
        }

        Ok(FileDiffStats {
            files,
            insertions: total_insertions,
            deletions: total_deletions,
        })
    }

    /// Computes per-checkpoint diff summaries (changes made during each turn) for the rewind
    /// picker UI, matching Claude Code's `MessageSelector` list metadata.
    pub async fn checkpoint_summaries(
        &self,
        checkpoint_ids: &[String],
        file_systems: &FileSystemsByEnvironment,
    ) -> Result<Vec<CheckpointDiffSummary>, FileCheckpointError> {
        let _permit = self
            .operation_lock
            .acquire()
            .await
            .map_err(|_| FileCheckpointError::OperationLockClosed)?;

        let state = self.state()?.clone();
        let mut summaries = Vec::with_capacity(checkpoint_ids.len());

        for (index, checkpoint_id) in checkpoint_ids.iter().enumerate() {
            let Some(start_snapshot) = state.find_snapshot(checkpoint_id) else {
                summaries.push(CheckpointDiffSummary {
                    checkpoint_id: checkpoint_id.clone(),
                    can_restore: false,
                    files_changed: Vec::new(),
                    insertions: 0,
                    deletions: 0,
                });
                continue;
            };
            let end_snapshot = checkpoint_ids[index + 1..]
                .iter()
                .find_map(|next_id| state.find_snapshot(next_id));

            let mut files_changed = Vec::new();
            let mut total_insertions = 0usize;
            let mut total_deletions = 0usize;

            for (key, descriptor) in &state.tracked_files {
                let Some(before_entry) = state.resolve_target_backup(start_snapshot, key) else {
                    continue;
                };
                let before_bytes = match self
                    .read_backup_bytes(before_entry.backup.backup_file_name.as_deref())
                    .await
                {
                    Ok(bytes) => bytes,
                    Err(_) => continue,
                };
                let after_bytes = if let Some(end_snapshot) = end_snapshot {
                    let Some(after_entry) = state.resolve_target_backup(end_snapshot, key) else {
                        continue;
                    };
                    if before_entry.backup.backup_file_name == after_entry.backup.backup_file_name {
                        continue;
                    }
                    match self
                        .read_backup_bytes(after_entry.backup.backup_file_name.as_deref())
                        .await
                    {
                        Ok(bytes) => bytes,
                        Err(_) => continue,
                    }
                } else {
                    let Some(file_system) = file_systems.get(&descriptor.environment_id) else {
                        continue;
                    };
                    let Some(path_uri) = descriptor.path.to_inferred_path_uri() else {
                        continue;
                    };
                    match self
                        .read_origin_bytes(file_system.as_ref(), &path_uri)
                        .await
                    {
                        Ok(bytes) => bytes,
                        Err(_) => continue,
                    }
                };

                if let Some((insertions, deletions)) =
                    compute_byte_diff(before_bytes.as_deref(), after_bytes.as_deref())
                {
                    files_changed.push(descriptor.path.clone());
                    total_insertions = total_insertions.saturating_add(insertions);
                    total_deletions = total_deletions.saturating_add(deletions);
                }
            }

            summaries.push(CheckpointDiffSummary {
                checkpoint_id: checkpoint_id.clone(),
                can_restore: true,
                files_changed,
                insertions: total_insertions,
                deletions: total_deletions,
            });
        }

        Ok(summaries)
    }

    /// Restores tracked files on disk to the state captured at `checkpoint_id`.
    ///
    /// Pure, idempotent filesystem side-effect: does NOT mutate or discard `FileHistoryState`,
    /// matching Claude Code's `fileHistoryRewind`.
    pub async fn rewind(
        &self,
        checkpoint_id: &str,
        file_systems: &FileSystemsByEnvironment,
    ) -> Result<FileRewindOutcome, FileCheckpointError> {
        let _permit = self
            .operation_lock
            .acquire()
            .await
            .map_err(|_| FileCheckpointError::OperationLockClosed)?;

        let (tracked_files, target_snapshot, state_clone) = {
            let state = self.state()?;
            let Some(target) = state.find_snapshot(checkpoint_id).cloned() else {
                return Err(FileCheckpointError::SnapshotNotFound(
                    checkpoint_id.to_string(),
                ));
            };
            (state.tracked_files.clone(), target, state.clone())
        };

        let mut outcome = FileRewindOutcome::default();
        for (key, descriptor) in tracked_files {
            let Some(target_entry) = state_clone.resolve_target_backup(&target_snapshot, &key)
            else {
                outcome.failed.push(FileRewindFailure {
                    environment_id: descriptor.environment_id,
                    path: descriptor.path,
                    detail: "could not resolve backup version for tracked file".to_string(),
                });
                continue;
            };
            let Some(file_system) = file_systems.get(&descriptor.environment_id) else {
                outcome.failed.push(FileRewindFailure {
                    environment_id: descriptor.environment_id,
                    path: descriptor.path,
                    detail: "environment filesystem is unavailable".to_string(),
                });
                continue;
            };
            let Some(path_uri) = descriptor.path.to_inferred_path_uri() else {
                outcome.failed.push(FileRewindFailure {
                    environment_id: descriptor.environment_id,
                    path: descriptor.path,
                    detail: "stored path could not be resolved".to_string(),
                });
                continue;
            };

            let current_bytes = match self
                .read_origin_bytes(file_system.as_ref(), &path_uri)
                .await
            {
                Ok(bytes) => bytes,
                Err(err) => {
                    outcome.failed.push(FileRewindFailure {
                        environment_id: descriptor.environment_id,
                        path: descriptor.path,
                        detail: err.to_string(),
                    });
                    continue;
                }
            };
            let target_bytes = match self
                .read_backup_bytes(target_entry.backup.backup_file_name.as_deref())
                .await
            {
                Ok(bytes) => bytes,
                Err(err) => {
                    outcome.failed.push(FileRewindFailure {
                        environment_id: descriptor.environment_id,
                        path: descriptor.path,
                        detail: err.to_string(),
                    });
                    continue;
                }
            };

            let diff = compute_byte_diff(current_bytes.as_deref(), target_bytes.as_deref());
            let needs_restore = if diff.is_some() {
                true
            } else {
                self.check_origin_mode_changed(
                    &descriptor.environment_id,
                    &path_uri,
                    &target_entry.backup,
                )
                .await
            };
            if !needs_restore {
                continue;
            }

            match self
                .restore_backup(
                    &descriptor.environment_id,
                    file_system.as_ref(),
                    &path_uri,
                    &target_entry.backup,
                )
                .await
            {
                Ok(()) => {
                    let (insertions, deletions) = diff.unwrap_or((0, 0));
                    outcome.restored.push(FileDiffEntry {
                        environment_id: descriptor.environment_id,
                        path: descriptor.path,
                        change_kind: change_kind_for_restore(
                            current_bytes.is_some(),
                            target_bytes.is_some(),
                        ),
                        insertions,
                        deletions,
                    });
                }
                Err(err) => {
                    outcome.failed.push(FileRewindFailure {
                        environment_id: descriptor.environment_id,
                        path: descriptor.path,
                        detail: err.to_string(),
                    });
                }
            }
        }

        Ok(outcome)
    }

    /// Migrates file-history backups and snapshots from `source_thread_id` to `dest_thread_id`
    /// using hard links (falling back to file copy), matching Claude Code's
    /// `copyFileHistoryForResume`.
    ///
    /// - Idempotent: if `dest_thread_id` already has a `snapshots.jsonl`, returns early without
    ///   overwriting it (so resuming a forked thread never clobbers child snapshots).
    /// - TOCTOU-safe: reads `snapshots.jsonl` first, optionally filters to `surviving_turn_ids`,
    ///   and copies only the backup blobs referenced by the retained snapshots.
    pub async fn copy_for_fork(
        codex_home: &AbsolutePathBuf,
        source_thread_id: ThreadId,
        dest_thread_id: ThreadId,
        surviving_turn_ids: Option<&HashSet<String>>,
    ) -> Result<(), FileCheckpointError> {
        if source_thread_id == dest_thread_id {
            return Ok(());
        }
        let source_dir = codex_home
            .join(FILE_HISTORY_DIR)
            .join(source_thread_id.to_string());
        let source_log_path = source_dir.join(SNAPSHOTS_LOG_FILE);
        let log_contents = match tokio::fs::read_to_string(source_log_path.as_path()).await {
            Ok(contents) => contents,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(FileCheckpointError::Io(err)),
        };

        let dest_dir = codex_home
            .join(FILE_HISTORY_DIR)
            .join(dest_thread_id.to_string());
        let dest_log_path = dest_dir.join(SNAPSHOTS_LOG_FILE);
        if tokio::fs::try_exists(dest_log_path.as_path()).await? {
            return Ok(());
        }

        let mut filtered_lines = Vec::new();
        let mut referenced_backups = HashSet::new();
        for line in log_contents.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let record: SnapshotLogRecord = match serde_json::from_str(trimmed) {
                Ok(record) => record,
                Err(_) => continue,
            };
            if let Some(allowed) = surviving_turn_ids
                && !allowed.contains(&record.checkpoint_id)
            {
                continue;
            }
            for entry in record.snapshot.tracked_file_backups.values() {
                if let Some(backup_name) = entry.backup.backup_file_name.as_deref()
                    && validate_backup_file_name(backup_name).is_ok()
                {
                    referenced_backups.insert(backup_name.to_string());
                }
            }
            filtered_lines.push(trimmed);
        }
        if filtered_lines.is_empty() {
            return Ok(());
        }

        create_private_dir(dest_dir.as_path()).await?;
        for backup_name in referenced_backups {
            let src_path = source_dir.join(&backup_name).into_path_buf();
            let dst_path = dest_dir.join(&backup_name).into_path_buf();
            if !tokio::fs::try_exists(&src_path).await? {
                continue;
            }
            match tokio::fs::hard_link(&src_path, &dst_path).await {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => {
                    tokio::fs::copy(&src_path, &dst_path).await?;
                }
            }
        }

        let temp_log = dest_dir.join(format!(".snapshots.{}.tmp", uuid::Uuid::new_v4()));
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(temp_log.as_path())
            .await?;
        for line in filtered_lines {
            file.write_all(line.as_bytes()).await?;
            file.write_all(b"\n").await?;
        }
        file.sync_data().await?;
        drop(file);
        if let Err(err) = tokio::fs::rename(temp_log.as_path(), dest_log_path.as_path()).await {
            let _ = tokio::fs::remove_file(temp_log.as_path()).await;
            return Err(FileCheckpointError::Io(err));
        }
        Ok(())
    }
}

#[cfg(test)]
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn canonical_key_for_test(environment_id: &str, raw_path: &str) -> CanonicalFileKey {
    CanonicalFileKey::new(environment_id, &crate::model::normalize_path_key(raw_path))
}
