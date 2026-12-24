//! Immutable, checkpoint-scoped file history snapshots for workspace files modified by tools.
//!
//! Aligned with Claude Code's `fileHistory` design:
//! - Each user turn creates an immutable `FileHistorySnapshot` covering every tracked file.
//! - Before a tool edits or creates a file not yet tracked in the latest snapshot, its pre-edit
//!   content (or absence marker) is backed up as `v1` and retroactively attached to the latest
//!   snapshot.
//! - Rewinding to a checkpoint is a pure, idempotent filesystem restore that never destroys
//!   snapshots or backup files, so code-only restores and repeated rewinds always remain valid.

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::Mutex;

use codex_file_system::ExecutorFileSystem;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::LegacyAppPathString;
use serde::Serialize;
use thiserror::Error;
use tokio::sync::Semaphore;

mod api;
mod model;
mod storage;

pub type FileSystemsByEnvironment = HashMap<String, Arc<dyn ExecutorFileSystem>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FileRestoreChangeKind {
    Create,
    Update,
    Delete,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffEntry {
    pub environment_id: String,
    pub path: LegacyAppPathString,
    pub change_kind: FileRestoreChangeKind,
    pub insertions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiffStats {
    pub files: Vec<FileDiffEntry>,
    pub insertions: usize,
    pub deletions: usize,
}

impl FileDiffStats {
    pub fn has_changes(&self) -> bool {
        !self.files.is_empty()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointDiffSummary {
    pub checkpoint_id: String,
    pub can_restore: bool,
    pub files_changed: Vec<LegacyAppPathString>,
    pub insertions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRewindFailure {
    pub environment_id: String,
    pub path: LegacyAppPathString,
    pub detail: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRewindOutcome {
    pub restored: Vec<FileDiffEntry>,
    pub failed: Vec<FileRewindFailure>,
}

#[derive(Debug, Error)]
pub enum FileCheckpointError {
    #[error("file history I/O failed: {0}")]
    Io(#[from] io::Error),
    #[error("file history data is invalid: {0}")]
    InvalidData(String),
    #[error("file history snapshot for checkpoint `{0}` was not found")]
    SnapshotNotFound(String),
    #[error("file history state lock was poisoned")]
    LockPoisoned,
    #[error("file history operation lock was closed")]
    OperationLockClosed,
}

/// Durable, append-only file history store for one Codex thread.
pub struct FileCheckpointStore {
    thread_dir: AbsolutePathBuf,
    snapshots_log_path: AbsolutePathBuf,
    state: Mutex<model::FileHistoryState>,
    operation_lock: Semaphore,
}

#[cfg(test)]
#[path = "../test/lib_tests.rs"]
mod tests;
