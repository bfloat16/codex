use codex_app_server_protocol::JSONRPCErrorError;
use codex_core::CodexThread;
use codex_protocol::protocol::SessionSource;

/// Returns whether a thread accepts direct app-server turn input.
pub(super) fn can_accept_direct_input(_session_source: &SessionSource) -> bool {
    true
}

pub(super) async fn ensure_direct_input_allowed(
    _thread: &CodexThread,
) -> Result<(), JSONRPCErrorError> {
    Ok(())
}
