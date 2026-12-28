use std::process::Stdio;
use std::time::Duration;

use anyhow::Result;
use codex_utils_absolute_path::canonicalize_existing_preserving_symlinks;
use codex_utils_cargo_bin::cargo_bin;
use pretty_assertions::assert_eq;
use serde_json::Value;
use tempfile::TempDir;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::process::Command;

#[tokio::test]
async fn app_server_stdio_subcommand_handles_initialize() -> Result<()> {
    let codex_home = TempDir::new()?;
    let codex_bin = cargo_bin("codex")?;

    let mut child = Command::new(&codex_bin)
        .args(["app-server", "--listen", "stdio://"])
        .env("CODEX_HOME", codex_home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let mut stdin = child.stdin.take().expect("stdin piped");
    let stdout = child.stdout.take().expect("stdout piped");
    let mut reader = BufReader::new(stdout);

    let init_request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": {
                "name": "codex-cli-integration-test",
                "title": "Codex CLI Test",
                "version": "0.1.0"
            }
        }
    });
    stdin
        .write_all(format!("{init_request}\n").as_bytes())
        .await?;
    stdin.flush().await?;

    let mut line = String::new();
    let bytes_read =
        tokio::time::timeout(Duration::from_secs(30), reader.read_line(&mut line)).await??;
    assert!(bytes_read > 0, "app-server closed stdout before responding");

    let response: Value = serde_json::from_str(line.trim())?;
    assert_eq!(response["id"], Value::from(1));

    let reported_home = response["result"]["codexHome"]
        .as_str()
        .expect("initialize response should include codexHome");
    let expected_home = canonicalize_existing_preserving_symlinks(codex_home.path())?;
    assert_eq!(
        canonicalize_existing_preserving_symlinks(std::path::Path::new(reported_home))?,
        expected_home
    );
    assert!(
        response["result"]["userAgent"]
            .as_str()
            .is_some_and(|ua| !ua.is_empty()),
        "initialize response should include non-empty userAgent"
    );

    drop(stdin);
    let status = tokio::time::timeout(Duration::from_secs(15), child.wait()).await??;
    assert!(status.success(), "app-server exited with {status}");

    Ok(())
}
