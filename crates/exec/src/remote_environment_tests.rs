use std::path::Path;

use codex_app_server_client::EnvironmentManager;
use codex_app_server_protocol::TurnEnvironmentParams;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use codex_utils_path_uri::LegacyAppPathString;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::parse_remote_cwd;
use super::resolve_selected_environments;

#[test]
fn parse_remote_cwd_accepts_foreign_posix_path() {
    let cwd = parse_remote_cwd("linux", Path::new("/srv/app"))
        .expect("POSIX absolute path should parse on any host OS");
    assert_eq!(cwd.as_str(), "/srv/app");
}

#[test]
fn parse_remote_cwd_rejects_relative_path() {
    let err = parse_remote_cwd("linux", Path::new("app/src"))
        .expect_err("relative path should be rejected for remote environments");
    assert!(
        err.to_string().contains("expected an absolute POSIX"),
        "unexpected error: {err}"
    );
}

#[tokio::test]
async fn resolve_selected_environments_returns_none_for_single_local_or_none() {
    let manager = EnvironmentManager::default_for_tests();
    let local_cwd = test_path_buf("/host/workspace").abs();
    let resolved_default = resolve_selected_environments(
        &manager,
        &[],
        local_cwd.as_path(),
        std::slice::from_ref(&local_cwd),
        Some(Path::new("/srv/app")),
    )
    .await
    .expect("default local environment manager should succeed");
    assert_eq!(resolved_default, None);

    let resolved_local = resolve_selected_environments(
        &manager,
        &["local".to_string()],
        local_cwd.as_path(),
        std::slice::from_ref(&local_cwd),
        /*cli_cwd*/ None,
    )
    .await
    .expect("explicit single local selection should succeed");
    assert_eq!(resolved_local, None);

    let resolved_none = resolve_selected_environments(
        &manager,
        &["none".to_string()],
        local_cwd.as_path(),
        std::slice::from_ref(&local_cwd),
        /*cli_cwd*/ None,
    )
    .await
    .expect("explicit none selection should succeed");
    assert_eq!(resolved_none, None);
}

#[tokio::test]
async fn resolve_selected_environments_preserves_remote_primary_and_local_secondary() {
    let codex_home = TempDir::new().expect("tempdir");
    std::fs::write(
        codex_home.path().join("environments.toml"),
        r#"
default = "local"

[[environments]]
id = "a100-s04"
program = "unused-remote-helper"
args = []
"#,
    )
    .expect("write environments.toml");

    let mut prepared = EnvironmentManager::prepare_from_codex_home(codex_home.path())
        .await
        .expect("prepare environments");
    let selected = vec!["a100-s04".to_string(), "local".to_string()];
    prepared
        .select_environments(&selected)
        .expect("select remote + local");
    let local_runtime_paths = codex_app_server_client::ExecServerRuntimePaths::from_optional_paths(
        std::env::current_exe().ok(),
        /*codex_linux_sandbox_exe*/ None,
    )
    .expect("runtime paths");
    let manager = prepared
        .build(
            Some(local_runtime_paths),
            codex_core::config::ConfigBuilder::default()
                .codex_home(codex_home.path().to_path_buf())
                .build()
                .await
                .expect("config")
                .http_client_factory(),
        )
        .expect("build environment manager");

    let local_cwd: AbsolutePathBuf = test_path_buf("/host/workspace").abs();
    let extra_root: AbsolutePathBuf = test_path_buf("/host/shared").abs();
    let local_roots = vec![local_cwd.clone(), extra_root.clone()];

    let resolved = resolve_selected_environments(
        &manager,
        &selected,
        local_cwd.as_path(),
        &local_roots,
        Some(Path::new("/srv/app")),
    )
    .await
    .expect("resolve remote + local")
    .expect("multi-environment selection should emit explicit params");

    assert_eq!(
        resolved,
        vec![
            TurnEnvironmentParams {
                environment_id: "a100-s04".to_string(),
                cwd: LegacyAppPathString::from_string("/srv/app".to_string()),
                runtime_workspace_roots: None,
            },
            TurnEnvironmentParams {
                environment_id: "local".to_string(),
                cwd: LegacyAppPathString::from_path(local_cwd.as_path()),
                runtime_workspace_roots: Some(vec![
                    LegacyAppPathString::from_path(local_cwd.as_path()),
                    LegacyAppPathString::from_path(extra_root.as_path()),
                ]),
            },
        ]
    );
}
