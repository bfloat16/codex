use std::net::SocketAddr;

use clap::Parser;
use codex_app_server::AppServerTransport;
use codex_protocol::protocol::SessionSource;
use pretty_assertions::assert_eq;

use super::AppServerCli;

#[test]
fn parses_default_app_server_flags() {
    let cli = AppServerCli::try_parse_from(["app-server"])
        .expect("default app-server CLI flags should parse");

    assert_eq!(cli.listen, AppServerTransport::Stdio);
    assert_eq!(cli.session_source, SessionSource::VSCode);
    assert!(!cli.strict_config);
}

#[test]
fn parses_websocket_listen_session_source_and_strict_config() {
    let cli = AppServerCli::try_parse_from([
        "app-server",
        "--listen",
        "ws://127.0.0.1:4500",
        "--session-source",
        "cli",
        "--strict-config",
    ])
    .expect("app-server CLI flags should parse");

    let expected_addr: SocketAddr = "127.0.0.1:4500".parse().expect("valid socket addr");
    assert_eq!(
        cli.listen,
        AppServerTransport::WebSocket {
            bind_address: expected_addr,
        }
    );
    assert_eq!(cli.session_source, SessionSource::Cli);
    assert!(cli.strict_config);
}
