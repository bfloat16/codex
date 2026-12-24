use super::*;

#[test]
fn win_to_wsl_basic() {
    assert_eq!(
        win_path_to_wsl(r"C:\Temp\codex.zip").as_deref(),
        Some("/mnt/c/Temp/codex.zip")
    );
    assert_eq!(
        win_path_to_wsl("D:/Work/codex.tgz").as_deref(),
        Some("/mnt/d/Work/codex.tgz")
    );
    assert!(win_path_to_wsl("/home/user/codex").is_none());
}

#[test]
fn normalize_is_noop_on_unix_paths() {
    assert_eq!(normalize_for_wsl("/home/u/x"), "/home/u/x");
}
