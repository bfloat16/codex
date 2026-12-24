use super::*;
use codex_utils_absolute_path::AbsolutePathBuf;

#[test]
fn remote_connection_status_value_formats_display_value() -> color_eyre::Result<()> {
    assert_eq!(
        remote_connection_status_value(&AppServerTarget::Embedded, Some("1.2.3")),
        None
    );

    let websocket_target = AppServerTarget::Remote {
        endpoint: RemoteAppServerEndpoint::WebSocket {
            websocket_url: "ws://user:secret@127.0.0.1:4500/?token=abc#frag".to_string(),
            auth_token: Some("abc".to_string()),
        },
    };
    assert_eq!(
        remote_connection_status_value(&websocket_target, Some("1.2.3")),
        Some(RemoteConnectionStatus {
            address: "ws://127.0.0.1:4500/".to_string(),
            version: "v1.2.3".to_string(),
        })
    );

    let socket_path = AbsolutePathBuf::relative_to_current_dir("codex.sock")?;
    let daemon_target = AppServerTarget::LocalDaemon {
        endpoint: RemoteAppServerEndpoint::UnixSocket {
            socket_path: socket_path.clone(),
        },
    };
    assert_eq!(
        remote_connection_status_value(&daemon_target, /*server_version*/ None),
        Some(RemoteConnectionStatus {
            address: format!("unix://{}", socket_path.display()),
            version: "unknown".to_string(),
        })
    );
    Ok(())
}
