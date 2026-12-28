use std::time::Duration;

use anyhow::Result;
use codex_exec_server::EnvironmentManager;
use codex_exec_server::ExecServerRuntimePaths;
use codex_exec_server::ReadFileOptions;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_absolute_path::canonicalize_existing_preserving_symlinks;
use codex_utils_cargo_bin::cargo_bin;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

#[tokio::test]
async fn exec_server_stdio_subcommand_serves_environment_info_and_fs() -> Result<()> {
    let codex_home = TempDir::new()?;
    let workspace = TempDir::new()?;
    let expected_file = workspace.path().join("hello.txt");
    std::fs::write(&expected_file, b"hello remote codex")?;

    let codex_bin = cargo_bin("codex")?;
    let environments_toml = format!(
        r#"default = "stdio_remote"
include_local = false

[[environments]]
id = "stdio_remote"
program = {program}
args = ["exec-server", "--listen", "stdio", "--cwd", {cwd}]
initialize_timeout_sec = 30
"#,
        program = toml::Value::String(codex_bin.to_string_lossy().into_owned()),
        cwd = toml::Value::String(workspace.path().to_string_lossy().into_owned()),
    );
    std::fs::write(
        codex_home.path().join("environments.toml"),
        environments_toml,
    )?;

    let runtime_paths =
        ExecServerRuntimePaths::new(codex_bin, /*codex_linux_sandbox_exe*/ None)?;
    let manager = EnvironmentManager::from_codex_home(
        codex_home.path(),
        Some(runtime_paths),
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    )
    .await?;

    let environment = manager
        .default_environment()
        .expect("default stdio_remote environment should exist");
    assert!(environment.is_remote());

    let info = tokio::time::timeout(Duration::from_secs(30), environment.info()).await??;
    let reported_cwd_uri = info.cwd.expect("exec-server should advertise cwd");
    let reported_cwd = reported_cwd_uri.to_abs_path()?;
    let expected_cwd = AbsolutePathBuf::from_absolute_path(
        canonicalize_existing_preserving_symlinks(workspace.path())?,
    )?;
    assert_eq!(reported_cwd, expected_cwd);

    let file_uri = reported_cwd_uri.join("hello.txt")?;
    let contents = environment
        .get_filesystem()
        .read_file(&file_uri, ReadFileOptions::default(), /*sandbox*/ None)
        .await?;
    assert_eq!(contents, b"hello remote codex");

    Ok(())
}
