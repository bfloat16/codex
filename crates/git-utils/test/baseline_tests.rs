use super::*;
use pretty_assertions::assert_eq;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn git_stdout(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .expect("run git command");
    assert!(
        output.status.success(),
        "git command failed: {args:?}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[tokio::test]
async fn reset_creates_fresh_baseline() {
    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("repo");
    fs::create_dir_all(&root).expect("create root");
    fs::write(root.join("MEMORY.md"), "baseline").expect("write memory");

    reset_git_repository(&root).await.expect("reset repo");

    assert!(root.join(".git").is_dir());
    assert!(root.join(".git/index").is_file());
    let diff = diff_since_latest_init(&root).await.expect("diff");
    assert!(!diff.has_changes());
    assert_eq!(diff.unified_diff, "");
    assert_eq!(git_stdout(&root, &["status", "--porcelain"]), "");
    assert_eq!(git_stdout(&root, &["ls-files"]), "MEMORY.md\n");
}

#[tokio::test]
async fn ensure_recovers_from_unborn_repository() {
    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("repo");
    fs::create_dir_all(&root).expect("create root");
    fs::write(root.join("MEMORY.md"), "memory").expect("write memory");
    gix::init(&root).expect("init git repo without baseline commit");

    ensure_git_baseline_repository(&root)
        .await
        .expect("ensure repo");

    let diff = diff_since_latest_init(&root).await.expect("diff");
    assert!(!diff.has_changes());
    assert_eq!(git_stdout(&root, &["status", "--porcelain"]), "");
    assert_eq!(git_stdout(&root, &["ls-files"]), "MEMORY.md\n");
}

#[cfg(unix)]
#[tokio::test]
async fn write_index_ignores_configured_hooks_path() {
    use std::os::unix::fs::PermissionsExt;

    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("repo");
    let hooks_dir = root.join(".git/hooks-path-test");
    let marker_path = root.join("hook-ran");
    let hook_path = hooks_dir.join("post-index-change");

    fs::create_dir_all(&root).expect("create root");
    fs::write(root.join("MEMORY.md"), "baseline").expect("write memory");
    reset_git_repository(&root).await.expect("reset repo");
    fs::create_dir_all(&hooks_dir).expect("create hook dir");
    fs::write(
        &hook_path,
        format!(
            "#!/bin/sh\nprintf ran > \"{}\"\n",
            marker_path.to_string_lossy()
        ),
    )
    .expect("write post-index-change hook");
    let mut permissions = fs::metadata(&hook_path)
        .expect("read hook metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&hook_path, permissions).expect("mark hook executable");
    git_stdout(
        &root,
        &[
            "config",
            "core.hooksPath",
            hooks_dir.to_string_lossy().as_ref(),
        ],
    );

    write_index_from_head(&root).expect("rewrite baseline index");

    assert!(
        !marker_path.exists(),
        "baseline index writes should not invoke configured hook directories"
    );
}

#[tokio::test]
async fn diff_reports_added_modified_and_deleted_files() {
    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("repo");
    fs::create_dir_all(root.join("rollout_summaries")).expect("create rollout summaries");
    fs::write(root.join("MEMORY.md"), "old").expect("write memory");
    fs::write(
        root.join("rollout_summaries/deleted.md"),
        "thread_id: 00000000-0000-4000-8000-000000000001\nimportant stale evidence\n",
    )
    .expect("write rollout summary");
    reset_git_repository(&root).await.expect("reset repo");

    fs::write(root.join("MEMORY.md"), "new").expect("update memory");
    fs::write(root.join("memory_summary.md"), "summary").expect("write summary");
    fs::remove_file(root.join("rollout_summaries/deleted.md")).expect("delete summary");

    let diff = diff_since_latest_init(&root).await.expect("diff");
    assert_eq!(
        diff.changes,
        vec![
            GitBaselineChange {
                status: GitBaselineChangeStatus::Modified,
                path: "MEMORY.md".to_string(),
            },
            GitBaselineChange {
                status: GitBaselineChangeStatus::Added,
                path: "memory_summary.md".to_string(),
            },
            GitBaselineChange {
                status: GitBaselineChangeStatus::Deleted,
                path: "rollout_summaries/deleted.md".to_string(),
            },
        ]
    );
    assert!(
        diff.unified_diff
            .contains("diff --git a/MEMORY.md b/MEMORY.md")
    );
    assert!(diff.unified_diff.contains("-old"));
    assert!(diff.unified_diff.contains("+new"));
    assert!(
        diff.unified_diff
            .contains("diff --git a/memory_summary.md b/memory_summary.md")
    );
    assert!(diff.unified_diff.contains("+summary"));
    assert!(
        diff.unified_diff
            .contains("diff --git a/rollout_summaries/deleted.md b/rollout_summaries/deleted.md")
    );
    assert!(diff.unified_diff.contains("deleted file mode 100644"));
    assert!(
        diff.unified_diff
            .contains("-thread_id: 00000000-0000-4000-8000-000000000001")
    );
    assert!(diff.unified_diff.contains("-important stale evidence"));
}

#[tokio::test]
async fn reset_drops_previous_history() {
    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("repo");
    fs::create_dir_all(&root).expect("create root");
    fs::write(root.join("MEMORY.md"), "old").expect("write memory");
    reset_git_repository(&root).await.expect("reset repo");

    fs::write(root.join("MEMORY.md"), "new").expect("update memory");
    reset_git_repository(&root).await.expect("reset repo again");

    let repo = gix::open(&root).expect("open repo");
    let head = repo.head_id().expect("head").detach();
    let commit = repo.find_commit(head).expect("find head commit");
    assert_eq!(commit.parent_ids().count(), 0);
    let diff = diff_since_latest_init(&root).await.expect("diff");
    assert!(!diff.has_changes());
}

#[tokio::test]
async fn status_scan_does_not_write_added_file_blobs() {
    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("repo");
    fs::create_dir_all(&root).expect("create root");
    reset_git_repository(&root).await.expect("reset repo");
    let added_content = b"new uncommitted memory";
    fs::write(root.join("MEMORY.md"), added_content).expect("write memory");

    let diff = diff_since_latest_init(&root).await.expect("diff");
    assert!(diff.has_changes());

    let repo = gix::open(&root).expect("open repo");
    let added_oid = blob_oid(&repo, added_content).expect("compute added oid");
    assert!(
        repo.find_blob(added_oid).is_err(),
        "status scans should hash current files without writing loose git objects"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reports_executable_bit_changes_as_modified() {
    use std::os::unix::fs::PermissionsExt;

    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("repo");
    fs::create_dir_all(&root).expect("create root");
    let path = root.join("MEMORY.md");
    fs::write(&path, "same content").expect("write memory");
    reset_git_repository(&root).await.expect("reset repo");
    let mut permissions = fs::metadata(&path).expect("stat memory").permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    fs::set_permissions(&path, permissions).expect("chmod memory");

    let diff = diff_since_latest_init(&root).await.expect("diff");
    assert_eq!(
        diff.changes,
        vec![GitBaselineChange {
            status: GitBaselineChangeStatus::Modified,
            path: "MEMORY.md".to_string(),
        }]
    );
    assert!(diff.unified_diff.contains("old mode 100644"));
    assert!(diff.unified_diff.contains("new mode 100755"));
}
