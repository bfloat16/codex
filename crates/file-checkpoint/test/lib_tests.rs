use std::collections::HashMap;
use std::sync::Arc;

use codex_exec_server::LOCAL_FS;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;

fn env_fs() -> FileSystemsByEnvironment {
    let mut map: FileSystemsByEnvironment = HashMap::new();
    map.insert("local".to_string(), Arc::clone(&LOCAL_FS));
    map
}

fn path_uri(path: &std::path::Path) -> PathUri {
    PathUri::from_host_native_path(path).expect("local path uri")
}

#[tokio::test]
async fn track_edit_and_rewind_restores_modified_created_and_deleted_files() {
    let home = TempDir::new().expect("home");
    let workspace = TempDir::new().expect("workspace");
    let codex_home = AbsolutePathBuf::from_absolute_path(home.path()).expect("abs");
    let thread_id = ThreadId::new();
    let store = FileCheckpointStore::open(&codex_home, thread_id)
        .await
        .expect("open store");
    let file_systems = env_fs();

    let existing = workspace.path().join("existing.txt");
    let created = workspace.path().join("created.txt");
    std::fs::write(&existing, "line1\nline2\n").expect("write existing");

    // Turn 1: edits existing.txt
    store
        .make_snapshot("turn-1", &file_systems)
        .await
        .expect("snap 1");
    store
        .track_edit("turn-1", "local", LOCAL_FS.as_ref(), &[path_uri(&existing)])
        .await
        .expect("track existing");
    std::fs::write(&existing, "line1\nline2\nline3\n").expect("edit existing");

    // Turn 2: creates created.txt and edits existing.txt again
    store
        .make_snapshot("turn-2", &file_systems)
        .await
        .expect("snap 2");
    store
        .track_edit(
            "turn-2",
            "local",
            LOCAL_FS.as_ref(),
            &[path_uri(&created), path_uri(&existing)],
        )
        .await
        .expect("track turn 2");
    std::fs::write(&created, "brand new\n").expect("write created");
    std::fs::write(&existing, "line1\nchanged\nline3\nline4\n").expect("edit existing 2");

    // Check per-turn summaries
    let summaries = store
        .checkpoint_summaries(&["turn-1".to_string(), "turn-2".to_string()], &file_systems)
        .await
        .expect("summaries");
    assert_eq!(summaries.len(), 2);
    assert!(summaries[0].can_restore);
    assert_eq!(summaries[0].files_changed.len(), 1);
    assert_eq!(summaries[0].insertions, 1);
    assert_eq!(summaries[0].deletions, 0);
    assert!(summaries[1].can_restore);
    assert_eq!(summaries[1].files_changed.len(), 2);

    // Rewind to turn-2 (code-only): deletes created.txt, restores existing.txt to turn-1 result
    let outcome_t2 = store
        .rewind("turn-2", &file_systems)
        .await
        .expect("rewind turn-2");
    assert_eq!(outcome_t2.failed, Vec::new());
    assert_eq!(outcome_t2.restored.len(), 2);
    assert!(!created.exists());
    assert_eq!(
        std::fs::read_to_string(&existing).expect("read existing"),
        "line1\nline2\nline3\n"
    );

    // Rewind to turn-1: snapshots were NOT destroyed by code-only rewind!
    let outcome_t1 = store
        .rewind("turn-1", &file_systems)
        .await
        .expect("rewind turn-1");
    assert_eq!(outcome_t1.failed, Vec::new());
    assert_eq!(outcome_t1.restored.len(), 1);
    assert_eq!(
        std::fs::read_to_string(&existing).expect("read existing"),
        "line1\nline2\n"
    );

    // Re-open from disk and rewind forward to turn-2 again (idempotent & durable!)
    let reopened = FileCheckpointStore::open(&codex_home, thread_id)
        .await
        .expect("reopen");
    let outcome_forward = reopened
        .rewind("turn-2", &file_systems)
        .await
        .expect("rewind forward to turn-2");
    assert_eq!(outcome_forward.failed, Vec::new());
    assert_eq!(
        std::fs::read_to_string(&existing).expect("read existing"),
        "line1\nline2\nline3\n"
    );
}

#[tokio::test]
async fn track_edit_does_not_overwrite_v1_or_abort_other_paths_on_directory() {
    let home = TempDir::new().expect("home");
    let workspace = TempDir::new().expect("workspace");
    let codex_home = AbsolutePathBuf::from_absolute_path(home.path()).expect("abs");
    let store = FileCheckpointStore::open(&codex_home, ThreadId::new())
        .await
        .expect("open");
    let file_systems = env_fs();

    let dir_path = workspace.path().join("subdir");
    std::fs::create_dir(&dir_path).expect("mkdir");
    let good_file = workspace.path().join("good.txt");
    std::fs::write(&good_file, "v0\n").expect("write good");

    store
        .make_snapshot("turn-1", &file_systems)
        .await
        .expect("snap");
    // Passing a directory before good_file must NOT prevent good_file from being backed up!
    store
        .track_edit(
            "turn-1",
            "local",
            LOCAL_FS.as_ref(),
            &[path_uri(&dir_path), path_uri(&good_file)],
        )
        .await
        .expect("track edit");
    std::fs::write(&good_file, "v1\n").expect("modify good");

    // Calling track_edit again in the same turn must NOT overwrite v1 backup with "v1\n"!
    store
        .track_edit(
            "turn-1",
            "local",
            LOCAL_FS.as_ref(),
            &[path_uri(&good_file)],
        )
        .await
        .expect("repeat track edit");
    std::fs::write(&good_file, "v2\n").expect("modify good again");

    let outcome = store.rewind("turn-1", &file_systems).await.expect("rewind");
    assert_eq!(outcome.failed, Vec::new());
    assert_eq!(
        std::fs::read_to_string(&good_file).expect("read good"),
        "v0\n"
    );
}

#[tokio::test]
async fn copy_for_fork_preserves_file_history_independently() {
    let home = TempDir::new().expect("home");
    let workspace = TempDir::new().expect("workspace");
    let codex_home = AbsolutePathBuf::from_absolute_path(home.path()).expect("abs");
    let source_id = ThreadId::new();
    let dest_id = ThreadId::new();
    let file_systems = env_fs();

    let file = workspace.path().join("a.rs");
    std::fs::write(&file, "fn main() {}\n").expect("write");

    let source = FileCheckpointStore::open(&codex_home, source_id)
        .await
        .expect("open source");
    source
        .make_snapshot("t1", &file_systems)
        .await
        .expect("snap");
    source
        .track_edit("t1", "local", LOCAL_FS.as_ref(), &[path_uri(&file)])
        .await
        .expect("track");
    std::fs::write(&file, "fn main() { println!(\"hi\"); }\n").expect("edit");

    FileCheckpointStore::copy_for_fork(
        &codex_home,
        source_id,
        dest_id,
        /*surviving_turn_ids*/ None,
    )
    .await
    .expect("copy for fork");

    let forked = FileCheckpointStore::open(&codex_home, dest_id)
        .await
        .expect("open forked");
    assert!(forked.can_restore("t1"));
    let diff = forked
        .diff_stats("t1", &file_systems)
        .await
        .expect("diff stats");
    assert_eq!(diff.files.len(), 1);
    assert_eq!(diff.insertions, 1);
    assert_eq!(diff.deletions, 1);

    let outcome = forked.rewind("t1", &file_systems).await.expect("rewind");
    assert_eq!(outcome.failed, Vec::new());
    assert_eq!(
        std::fs::read_to_string(&file).expect("read"),
        "fn main() {}\n"
    );
}

#[test]
fn windows_path_canonicalization_collapses_case_prefix_and_slashes() {
    let a = api::canonical_key_for_test("local", r"D:\Project\Foo\Bar.rs");
    let b = api::canonical_key_for_test("local", r"\\?\d:/project/./foo/sub/../bar.rs");
    assert_eq!(a, b);

    let unc_a = api::canonical_key_for_test("local", r"\\Server\Share\Dir\File.txt");
    let unc_b = api::canonical_key_for_test("local", r"\\?\unc\server\share\dir\.\file.txt");
    assert_eq!(unc_a, unc_b);
}

#[tokio::test]
async fn copy_for_fork_filters_surviving_turns_and_never_overwrites_existing_child() {
    let home = TempDir::new().expect("home");
    let workspace = TempDir::new().expect("workspace");
    let codex_home = AbsolutePathBuf::from_absolute_path(home.path()).expect("abs");
    let parent_id = ThreadId::new();
    let child_id = ThreadId::new();
    let file_systems = env_fs();

    let file = workspace.path().join("f.txt");
    std::fs::write(&file, "v0\n").expect("write v0");
    let parent = FileCheckpointStore::open(&codex_home, parent_id)
        .await
        .expect("open parent");
    parent.make_snapshot("t1", &file_systems).await.expect("s1");
    parent
        .track_edit("t1", "local", LOCAL_FS.as_ref(), &[path_uri(&file)])
        .await
        .expect("track t1");
    std::fs::write(&file, "v1\n").expect("write v1");
    parent.make_snapshot("t2", &file_systems).await.expect("s2");
    std::fs::write(&file, "v2\n").expect("write v2");

    // Fork at t1 only: t2 must NOT be copied to child.
    let surviving = std::collections::HashSet::from(["t1".to_string()]);
    FileCheckpointStore::copy_for_fork(&codex_home, parent_id, child_id, Some(&surviving))
        .await
        .expect("copy for fork");

    let child = FileCheckpointStore::open(&codex_home, child_id)
        .await
        .expect("open child");
    assert!(child.can_restore("t1"));
    assert!(!child.can_restore("t2"));

    // Child adds its own t3 snapshot; calling copy_for_fork again (e.g. on resume) must be a no-op!
    child.make_snapshot("t3", &file_systems).await.expect("s3");
    FileCheckpointStore::copy_for_fork(
        &codex_home,
        parent_id,
        child_id,
        /*surviving_turn_ids*/ None,
    )
    .await
    .expect("second copy_for_fork is no-op");
    let reopened = FileCheckpointStore::open(&codex_home, child_id)
        .await
        .expect("reopen child");
    assert!(reopened.can_restore("t3"));
    assert!(!reopened.can_restore("t2"));
}

#[tokio::test]
async fn checkpoint_summaries_skip_intermediate_turns_without_snapshots() {
    let home = TempDir::new().expect("home");
    let workspace = TempDir::new().expect("workspace");
    let codex_home = AbsolutePathBuf::from_absolute_path(home.path()).expect("abs");
    let store = FileCheckpointStore::open(&codex_home, ThreadId::new())
        .await
        .expect("open");
    let file_systems = env_fs();

    let file = workspace.path().join("a.txt");
    std::fs::write(&file, "v0\n").expect("v0");
    store.make_snapshot("t1", &file_systems).await.expect("s1");
    store
        .track_edit("t1", "local", LOCAL_FS.as_ref(), &[path_uri(&file)])
        .await
        .expect("track t1");
    std::fs::write(&file, "v1\n").expect("v1");

    // t2 has no snapshot; t3 snapshots v1 and writes v2 + v3.
    store.make_snapshot("t3", &file_systems).await.expect("s3");
    std::fs::write(&file, "v2\nline2\nline3\n").expect("v2");

    let summaries = store
        .checkpoint_summaries(
            &["t1".to_string(), "t2".to_string(), "t3".to_string()],
            &file_systems,
        )
        .await
        .expect("summaries");
    // t1 only changed "v0\n" -> "v1\n" (+1 -1), NOT all the way to "v2\nline2\nline3\n"!
    assert_eq!(summaries[0].insertions, 1);
    assert_eq!(summaries[0].deletions, 1);
    assert!(!summaries[1].can_restore);
    assert_eq!(summaries[2].insertions, 3);
    assert_eq!(summaries[2].deletions, 1);
}
