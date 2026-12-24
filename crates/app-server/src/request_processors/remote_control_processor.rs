use crate::error_code::invalid_request;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::RemoteControlClientsListParams;
use codex_app_server_protocol::RemoteControlClientsListResponse;
use codex_app_server_protocol::RemoteControlClientsRevokeParams;
use codex_app_server_protocol::RemoteControlClientsRevokeResponse;
use codex_app_server_protocol::RemoteControlDisableResponse;
use codex_app_server_protocol::RemoteControlEnableResponse;
use codex_app_server_protocol::RemoteControlPairingStartParams;
use codex_app_server_protocol::RemoteControlPairingStartResponse;
use codex_app_server_protocol::RemoteControlPairingStatusParams;
use codex_app_server_protocol::RemoteControlPairingStatusResponse;
use codex_app_server_protocol::RemoteControlStatusReadResponse;

#[derive(Clone, Default)]
pub(crate) struct RemoteControlRequestProcessor;

impl RemoteControlRequestProcessor {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) async fn enable(
        &self,
        _ephemeral: bool,
        _app_server_client_name: Option<&str>,
    ) -> Result<RemoteControlEnableResponse, JSONRPCErrorError> {
        Err(invalid_request("remote control has been removed"))
    }

    pub(crate) async fn disable(
        &self,
        _ephemeral: bool,
        _app_server_client_name: Option<&str>,
    ) -> Result<RemoteControlDisableResponse, JSONRPCErrorError> {
        Err(invalid_request("remote control has been removed"))
    }

    pub(crate) fn status_read(&self) -> Result<RemoteControlStatusReadResponse, JSONRPCErrorError> {
        Err(invalid_request("remote control has been removed"))
    }

    pub(crate) async fn pairing_start(
        &self,
        _params: RemoteControlPairingStartParams,
        _app_server_client_name: Option<&str>,
    ) -> Result<RemoteControlPairingStartResponse, JSONRPCErrorError> {
        Err(invalid_request("remote control has been removed"))
    }

    pub(crate) async fn pairing_status(
        &self,
        _params: RemoteControlPairingStatusParams,
    ) -> Result<RemoteControlPairingStatusResponse, JSONRPCErrorError> {
        Err(invalid_request("remote control has been removed"))
    }

    pub(crate) async fn clients_list(
        &self,
        _params: RemoteControlClientsListParams,
    ) -> Result<RemoteControlClientsListResponse, JSONRPCErrorError> {
        Err(invalid_request("remote control has been removed"))
    }

    pub(crate) async fn clients_revoke(
        &self,
        _params: RemoteControlClientsRevokeParams,
    ) -> Result<RemoteControlClientsRevokeResponse, JSONRPCErrorError> {
        Err(invalid_request("remote control has been removed"))
    }
}
