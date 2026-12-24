use super::*;
use crate::error_code::invalid_request;
use crate::request_serialization::RequestSerializationQueues;
use codex_app_server_protocol::PluginReconcileParams;
use codex_app_server_protocol::PluginSearchParams;

#[derive(Clone, Default)]
pub(crate) struct PluginRequestProcessor;

impl PluginRequestProcessor {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) async fn plugin_list(
        &self,
        _params: PluginListParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Ok(Some(
            PluginListResponse {
                marketplaces: Vec::new(),
                featured_plugin_ids: Vec::new(),
                marketplace_load_errors: Vec::new(),
            }
            .into(),
        ))
    }

    pub(crate) async fn plugin_search(
        &self,
        _params: PluginSearchParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_installed(
        &self,
        _params: PluginInstalledParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Ok(Some(
            PluginInstalledResponse {
                marketplaces: Vec::new(),
                marketplace_load_errors: Vec::new(),
            }
            .into(),
        ))
    }

    pub(crate) async fn plugin_reconcile(
        &self,
        _params: PluginReconcileParams,
        _config_processor: ConfigRequestProcessor,
        _request_serialization_queues: &RequestSerializationQueues,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_read(
        &self,
        _params: PluginReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_skill_read(
        &self,
        _params: PluginSkillReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_share_save(
        &self,
        _params: PluginShareSaveParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_share_update_targets(
        &self,
        _params: PluginShareUpdateTargetsParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_share_list(
        &self,
        _params: PluginShareListParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_share_checkout(
        &self,
        _params: PluginShareCheckoutParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_share_delete(
        &self,
        _params: PluginShareDeleteParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_install(
        &self,
        _params: PluginInstallParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }

    pub(crate) async fn plugin_uninstall(
        &self,
        _params: PluginUninstallParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugins have been removed"))
    }
}
