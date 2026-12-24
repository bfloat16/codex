use super::inject_git_safe_directory;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn safe_directory_value(path: &Path) -> String {
    dunce::canonicalize(path)
        .expect("canonicalize path")
        .to_string_lossy()
        .replace("\\\\", "/")
}

#[test]
fn injects_safe_directory_for_git_directory() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    let nested = repo.join("nested");
    fs::create_dir_all(repo.join(".git")).expect("create .git");
    fs::create_dir_all(&nested).expect("create nested dir");

    let mut env_map = HashMap::new();
    inject_git_safe_directory(&mut env_map, &nested);

    let git_path = safe_directory_value(&repo);
    let expected = HashMap::from([
        ("GIT_CONFIG_COUNT".to_string(), "2".to_string()),
        ("GIT_CONFIG_KEY_0".to_string(), "safe.directory".to_string()),
        ("GIT_CONFIG_VALUE_0".to_string(), git_path.clone()),
        ("GIT_CONFIG_KEY_1".to_string(), "safe.directory".to_string()),
        ("GIT_CONFIG_VALUE_1".to_string(), format!("{git_path}/*")),
    ]);
    assert_eq!(env_map, expected);
}

#[test]
fn injects_worktree_root_for_gitfile() {
    let temp = TempDir::new().expect("tempdir");
    let repo = temp.path().join("repo");
    let nested = repo.join("nested");
    fs::create_dir_all(&nested).expect("create nested dir");
    fs::write(
        repo.join(".git"),
        "gitdir: C:/Users/example/repo/.git/worktrees/codex3\n",
    )
    .expect("write .git file");

    let mut env_map = HashMap::new();
    inject_git_safe_directory(&mut env_map, &nested);

    let git_path = safe_directory_value(&repo);
    let expected = HashMap::from([
        ("GIT_CONFIG_COUNT".to_string(), "2".to_string()),
        ("GIT_CONFIG_KEY_0".to_string(), "safe.directory".to_string()),
        ("GIT_CONFIG_VALUE_0".to_string(), git_path.clone()),
        ("GIT_CONFIG_KEY_1".to_string(), "safe.directory".to_string()),
        ("GIT_CONFIG_VALUE_1".to_string(), format!("{git_path}/*")),
    ]);
    assert_eq!(env_map, expected);
}
