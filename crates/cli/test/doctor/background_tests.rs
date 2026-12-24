use std::path::PathBuf;

use codex_core::config::ConfigBuilder;
use pretty_assertions::assert_eq;

use super::*;

async fn test_config(codex_home: PathBuf) -> Config {
    ConfigBuilder::default()
        .codex_home(codex_home)
        .build()
        .await
        .expect("config")
}

fn create_socket_placeholder(config: &Config) {
    let socket_path =
        codex_app_server::app_server_control_socket_path(&config.codex_home).expect("socket path");
    std::fs::create_dir_all(socket_path.parent().expect("socket parent"))
        .expect("create socket dir");
    std::fs::write(socket_path, "").expect("create socket placeholder");
}

#[tokio::test]
async fn not_running_background_server_stays_ok_without_version() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = test_config(temp.path().to_path_buf()).await;

    let check = background_server_check(&config).await;

    assert_eq!(check.status, CheckStatus::Ok);
    assert_eq!(check.summary, "background server is not running");
    assert!(check.details.contains(&"status: not running".to_string()));
    assert!(
        !check
            .details
            .iter()
            .any(|detail| detail.starts_with("app-server version:"))
    );
}

#[test]
fn running_background_server_reports_app_server_version() {
    let status = SocketStatus::Running("1.2.3".to_string());

    assert_eq!(status.check_status(), CheckStatus::Ok);
    assert_eq!(status.summary(), "background server is running");
    assert_eq!(status.detail_label(), "running");
    assert_eq!(
        status.app_server_version_detail(),
        Some("app-server version: 1.2.3".to_string())
    );
}

#[tokio::test]
async fn failed_version_probe_reports_unavailable() {
    let temp = tempfile::tempdir().expect("tempdir");
    let config = test_config(temp.path().to_path_buf()).await;
    create_socket_placeholder(&config);

    let check = background_server_check(&config).await;

    assert_eq!(check.status, CheckStatus::Warning);
    assert_eq!(
        check.summary,
        "background server socket is stale or unreachable"
    );
    assert!(
        check
            .details
            .contains(&"status: stale or unreachable".to_string())
    );
    assert!(
        check
            .details
            .iter()
            .any(|detail| detail.starts_with("app-server version: unavailable ("))
    );
}
