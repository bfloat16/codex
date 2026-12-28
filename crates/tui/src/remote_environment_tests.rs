use std::path::Path;

use codex_exec_server::EnvironmentManager;
use pretty_assertions::assert_eq;

use super::parse_remote_cwd;
use super::resolve_default_remote_environments;

#[test]
fn parse_remote_cwd_accepts_foreign_posix_path() {
    let cwd = parse_remote_cwd("linux", Path::new("/home/dev/project"))
        .expect("POSIX absolute path should parse on any host OS");
    assert_eq!(cwd.as_str(), "/home/dev/project");
}

#[test]
fn parse_remote_cwd_rejects_relative_path() {
    let err = parse_remote_cwd("linux", Path::new("relative/repo"))
        .expect_err("relative path should be rejected for remote environments");
    assert!(
        err.to_string().contains("expected an absolute POSIX"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn resolve_default_remote_environments_returns_none_for_local_manager() {
    let manager = EnvironmentManager::default_for_tests();
    let resolved = resolve_default_remote_environments(&manager, Some(Path::new("/home/dev")))
        .await
        .expect("local environment manager should succeed");
    assert_eq!(resolved, None);
}
