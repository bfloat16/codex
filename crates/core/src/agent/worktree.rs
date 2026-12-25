//! Git worktree isolation for subagents spawned with `isolation: "worktree"`.
//!
//! Creates a detached managed worktree via `codex-worktree` and automatically removes it
//! on completion when the subagent made neither working-tree edits nor commits.

use codex_worktree::CreateWorktree;
use codex_worktree::WorktreeManager;
use codex_worktree::WorktreeSettings;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

/// Isolated git worktree allocated for a single subagent run.
#[derive(Debug, Clone)]
pub(crate) struct SubagentWorktree {
    pub(crate) root: PathBuf,
    pub(crate) cwd: PathBuf,
    pub(crate) source_root: PathBuf,
    pub(crate) head_sha: String,
    pub(crate) branch: Option<String>,
}

/// Retained worktree coordinates returned to the parent when the subagent made changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedWorktree {
    pub(crate) path: String,
    pub(crate) branch: Option<String>,
}

/// Creates a new isolated git worktree under `<codex_home>/worktrees`.
pub(crate) async fn create_subagent_worktree(
    codex_home: PathBuf,
    source_cwd: PathBuf,
) -> Result<SubagentWorktree, String> {
    tokio::task::spawn_blocking(move || {
        let settings = WorktreeSettings::for_cli(&codex_home, None)
            .map_err(|err| format!("failed to initialize worktree settings: {err}"))?;
        let manager = WorktreeManager::new(settings);
        let created = manager
            .create(&CreateWorktree {
                source_cwd,
                base: None,
            })
            .map_err(|err| format!("failed to create isolated git worktree: {err}"))?;
        Ok(SubagentWorktree {
            root: created.root,
            cwd: created.cwd,
            source_root: created.source_root,
            head_sha: created.head_sha,
            branch: created.branch,
        })
    })
    .await
    .map_err(|err| format!("worktree creation task failed: {err}"))?
}

impl SubagentWorktree {
    /// Checks whether the subagent modified files or moved `HEAD`.
    ///
    /// If unchanged, removes the temporary worktree and returns `None`.
    /// If changed, keeps the worktree on disk and returns its path and branch.
    pub(crate) async fn cleanup_if_unchanged(self) -> Option<RetainedWorktree> {
        tokio::task::spawn_blocking(move || {
            let changed = worktree_has_changes(&self.root, &self.head_sha).unwrap_or(true);
            if !changed {
                remove_worktree(&self.source_root, &self.root);
                return None;
            }
            let branch = current_worktree_branch(&self.root).or(self.branch);
            Some(RetainedWorktree {
                path: self.cwd.to_string_lossy().to_string(),
                branch,
            })
        })
        .await
        .ok()
        .flatten()
    }
}

fn git_command() -> Command {
    let mut cmd = Command::new("git");
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

fn current_worktree_branch(worktree_root: &Path) -> Option<String> {
    let out = git_command()
        .arg("-C")
        .arg(worktree_root)
        .args(["symbolic-ref", "--short", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

fn worktree_has_changes(worktree_root: &Path, expected_head: &str) -> std::io::Result<bool> {
    let status = git_command()
        .arg("-C")
        .arg(worktree_root)
        .args(["status", "--porcelain"])
        .output()?;
    if !status.status.success() {
        return Ok(true);
    }
    if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
        return Ok(true);
    }

    let head = git_command()
        .arg("-C")
        .arg(worktree_root)
        .args(["rev-parse", "HEAD"])
        .output()?;
    if !head.status.success() {
        return Ok(true);
    }
    let current_head = String::from_utf8_lossy(&head.stdout).trim().to_string();
    Ok(current_head != expected_head)
}

fn remove_worktree(source_root: &Path, worktree_root: &Path) {
    let removed = git_command()
        .arg("-C")
        .arg(source_root)
        .args(["worktree", "remove", "--force"])
        .arg(worktree_root)
        .output()
        .is_ok_and(|out| out.status.success());
    if !removed {
        let _ = std::fs::remove_dir_all(worktree_root);
        let _ = git_command()
            .arg("-C")
            .arg(source_root)
            .args(["worktree", "prune"])
            .output();
    }
    // Remove the empty managed bucket directory (`<codex_home>/worktrees/<bucket>`) if empty.
    if let Some(bucket_dir) = worktree_root.parent() {
        let _ = std::fs::remove_dir(bucket_dir);
    }
}
