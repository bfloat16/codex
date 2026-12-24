use super::load_or_create_cap_sids;
use super::workspace_cap_sid_for_cwd;
use super::workspace_write_cap_sid_for_root;
use super::writable_root_cap_sid_for_path;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

#[test]
fn equivalent_cwd_spellings_share_workspace_sid_key() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).expect("create codex home");

    let workspace = temp.path().join("WorkspaceRoot");
    std::fs::create_dir_all(&workspace).expect("create workspace root");

    let canonical = dunce::canonicalize(&workspace).expect("canonical workspace root");
    let alt_spelling = PathBuf::from(
        canonical
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_uppercase(),
    );

    let first_sid = workspace_cap_sid_for_cwd(&codex_home, canonical.as_path()).expect("first sid");
    let second_sid =
        workspace_cap_sid_for_cwd(&codex_home, alt_spelling.as_path()).expect("second sid");

    assert_eq!(first_sid, second_sid);

    let caps = load_or_create_cap_sids(&codex_home).expect("load caps");
    assert_eq!(caps.workspace_by_cwd.len(), 1);
}

#[test]
fn write_roots_get_path_scoped_sids() {
    let temp = tempfile::tempdir().expect("tempdir");
    let codex_home = temp.path().join("codex-home");
    std::fs::create_dir_all(&codex_home).expect("create codex home");

    let workspace = temp.path().join("workspace");
    let extra_root = temp.path().join("extra-root");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    std::fs::create_dir_all(&extra_root).expect("create extra root");

    let workspace_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &workspace)
        .expect("workspace sid");
    let extra_sid = workspace_write_cap_sid_for_root(&codex_home, &workspace, &extra_root)
        .expect("extra root sid");

    assert_ne!(workspace_sid, extra_sid);
    assert_eq!(
        extra_sid,
        writable_root_cap_sid_for_path(&codex_home, &extra_root).expect("extra root sid again")
    );

    let caps = load_or_create_cap_sids(&codex_home).expect("load caps");
    assert_eq!(caps.workspace_by_cwd.len(), 1);
    assert_eq!(caps.writable_root_by_path.len(), 1);
}
