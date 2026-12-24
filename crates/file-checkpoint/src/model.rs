use std::collections::BTreeMap;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use codex_utils_path_uri::LegacyAppPathString;
use codex_utils_path_uri::PathUri;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;

use crate::FileCheckpointError;
use crate::FileRestoreChangeKind;

pub(super) const MAX_SNAPSHOTS: usize = 100;

/// Canonical cross-platform key for a tracked file.
///
/// On Windows, paths differing only by drive letter case, verbatim prefix (`\\?\`), or slash
/// direction collapse to the same key so repeated edits never split into duplicate entries.
/// Serialized as a single string (`"<env>::<normalized_path>"`) so `BTreeMap<CanonicalFileKey, _>`
/// encodes cleanly as a JSON object in `snapshots.jsonl`.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub(super) struct CanonicalFileKey(pub(super) String);

impl CanonicalFileKey {
    pub(super) fn new(environment_id: &str, normalized_path: &str) -> Self {
        Self(format!("{environment_id}::{normalized_path}"))
    }

    pub(super) fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TrackedFileDescriptor {
    pub(super) environment_id: String,
    pub(super) path: LegacyAppPathString,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileHistoryBackup {
    /// `None` means the file did not exist at this snapshot version.
    pub(super) backup_file_name: Option<String>,
    pub(super) version: u32,
    pub(super) backup_time_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mode: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TrackedFileBackup {
    pub(super) environment_id: String,
    pub(super) path: LegacyAppPathString,
    pub(super) backup: FileHistoryBackup,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FileHistorySnapshot {
    pub(super) checkpoint_id: String,
    pub(super) tracked_file_backups: BTreeMap<CanonicalFileKey, TrackedFileBackup>,
    pub(super) timestamp_ms: i64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SnapshotLogRecord {
    pub(super) checkpoint_id: String,
    pub(super) snapshot: FileHistorySnapshot,
    pub(super) is_snapshot_update: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct FileHistoryState {
    pub(super) snapshots: Vec<FileHistorySnapshot>,
    pub(super) tracked_files: BTreeMap<CanonicalFileKey, TrackedFileDescriptor>,
    pub(super) snapshot_sequence: u64,
}

impl FileHistoryState {
    pub(super) fn apply_record(&mut self, record: SnapshotLogRecord) {
        for (key, entry) in &record.snapshot.tracked_file_backups {
            self.tracked_files
                .entry(key.clone())
                .or_insert_with(|| TrackedFileDescriptor {
                    environment_id: entry.environment_id.clone(),
                    path: entry.path.clone(),
                });
        }

        if record.is_snapshot_update
            && let Some(existing) = self
                .snapshots
                .iter_mut()
                .rev()
                .find(|snapshot| snapshot.checkpoint_id == record.checkpoint_id)
        {
            *existing = record.snapshot;
            return;
        }

        self.snapshots.push(record.snapshot);
        if self.snapshots.len() > MAX_SNAPSHOTS {
            let overflow = self.snapshots.len() - MAX_SNAPSHOTS;
            self.snapshots.drain(..overflow);
        }
        self.snapshot_sequence = self.snapshot_sequence.saturating_add(1);
    }

    pub(super) fn find_snapshot(&self, checkpoint_id: &str) -> Option<&FileHistorySnapshot> {
        self.snapshots
            .iter()
            .rev()
            .find(|snapshot| snapshot.checkpoint_id == checkpoint_id)
    }

    /// Returns the earliest `version == 1` backup recorded for `key`, used when rewinding to a
    /// checkpoint that predates the file's first tracked edit.
    pub(super) fn first_version_backup(
        &self,
        key: &CanonicalFileKey,
    ) -> Option<&TrackedFileBackup> {
        for snapshot in &self.snapshots {
            if let Some(entry) = snapshot.tracked_file_backups.get(key)
                && entry.backup.version == 1
            {
                return Some(entry);
            }
        }
        None
    }

    /// Resolves the target backup for `key` at `target_snapshot`:
    /// - If `key` is present in `target_snapshot`, return that backup.
    /// - Otherwise, fall back to `v1` (which is either pre-first-edit content or `None` if the
    ///   file was created after `target_snapshot`).
    pub(super) fn resolve_target_backup<'a>(
        &'a self,
        target_snapshot: &'a FileHistorySnapshot,
        key: &CanonicalFileKey,
    ) -> Option<&'a TrackedFileBackup> {
        target_snapshot
            .tracked_file_backups
            .get(key)
            .or_else(|| self.first_version_backup(key))
    }
}

pub(super) fn canonical_file_key(
    environment_id: &str,
    path: &PathUri,
) -> Result<(CanonicalFileKey, LegacyAppPathString), FileCheckpointError> {
    let display_path = persisted_path(path)?;
    let normalized_path = normalize_path_key(display_path.as_str());
    Ok((
        CanonicalFileKey::new(environment_id, &normalized_path),
        display_path,
    ))
}

pub(super) fn persisted_path(path: &PathUri) -> Result<LegacyAppPathString, FileCheckpointError> {
    let convention = path.infer_path_convention().ok_or_else(|| {
        FileCheckpointError::InvalidData(format!("path convention is unknown for {path}"))
    })?;
    LegacyAppPathString::from_path_uri(path, convention)
        .map_err(|err| FileCheckpointError::InvalidData(err.to_string()))
}

pub(super) fn normalize_path_key(raw: &str) -> String {
    let trimmed = strip_windows_device_prefix(raw);

    if is_windows_like_path(&trimmed) {
        let is_unc = trimmed.starts_with(r"\\") || trimmed.starts_with("//");
        let body = if is_unc {
            trimmed.trim_start_matches(['\\', '/'])
        } else {
            trimmed.as_str()
        };
        let mut parts: Vec<&str> = Vec::new();
        for segment in body.split(['\\', '/']) {
            if segment.is_empty() || segment == "." {
                continue;
            }
            if segment == ".."
                && let Some(&last) = parts.last()
                && !is_windows_drive_segment(last)
                && last != ".."
            {
                parts.pop();
                continue;
            }
            parts.push(segment);
        }
        let mut normalized = if is_unc {
            format!(r"\\{}", parts.join(r"\"))
        } else if parts.len() == 1 && is_windows_drive_segment(parts[0]) {
            format!(r"{}\", parts[0])
        } else {
            parts.join(r"\")
        };
        while normalized.ends_with('\\') && normalized.len() > 3 {
            normalized.pop();
        }
        normalized.to_ascii_lowercase()
    } else {
        let is_abs = trimmed.starts_with('/');
        let mut parts: Vec<&str> = Vec::new();
        for segment in trimmed.split('/') {
            if segment.is_empty() || segment == "." {
                continue;
            }
            if segment == ".."
                && let Some(&last) = parts.last()
                && last != ".."
            {
                parts.pop();
                continue;
            }
            if segment == ".." && is_abs {
                continue;
            }
            parts.push(segment);
        }
        if is_abs {
            format!("/{}", parts.join("/"))
        } else {
            parts.join("/")
        }
    }
}

fn strip_windows_device_prefix(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with(r"\\?\unc\") || lower.starts_with("//?/unc/") {
        format!(r"\\{}", &raw[8..])
    } else if lower.starts_with(r"\\?\")
        || lower.starts_with("//?/")
        || lower.starts_with(r"\\.\")
        || lower.starts_with("//./")
    {
        raw[4..].to_string()
    } else {
        raw.to_string()
    }
}

fn is_windows_drive_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn is_windows_like_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || path.starts_with(r"\\")
        || path.starts_with("//")
}

pub(super) fn backup_file_name(key: &CanonicalFileKey, version: u32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(key.as_str().as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    format!("{}@v{version}", &digest[..16])
}

pub(super) fn validate_backup_file_name(name: &str) -> Result<(), FileCheckpointError> {
    let Some((hash_part, version_part)) = name.split_once("@v") else {
        return Err(FileCheckpointError::InvalidData(format!(
            "invalid backup file name `{name}`"
        )));
    };
    if hash_part.len() == 16
        && hash_part.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !version_part.is_empty()
        && version_part.bytes().all(|byte| byte.is_ascii_digit())
    {
        Ok(())
    } else {
        Err(FileCheckpointError::InvalidData(format!(
            "invalid backup file name `{name}`"
        )))
    }
}

pub(super) fn change_kind_for_restore(
    current_exists: bool,
    target_exists: bool,
) -> FileRestoreChangeKind {
    match (current_exists, target_exists) {
        (false, true) => FileRestoreChangeKind::Create,
        (true, false) => FileRestoreChangeKind::Delete,
        (true, true) | (false, false) => FileRestoreChangeKind::Update,
    }
}

pub(super) fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}
