use super::*;

#[derive(Clone, Default)]
pub(crate) struct AppsRequestProcessor;

impl AppsRequestProcessor {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn shutdown(&self) {}

    pub(crate) async fn apps_list(
        &self,
        _request_id: &ConnectionRequestId,
        _params: AppsListParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Ok(Some(
            AppsListResponse {
                data: Vec::new(),
                next_cursor: None,
            }
            .into(),
        ))
    }

    pub(crate) async fn apps_installed(
        &self,
        _params: AppsInstalledParams,
    ) -> Result<AppsInstalledResponse, JSONRPCErrorError> {
        Ok(AppsInstalledResponse { apps: Vec::new() })
    }

    pub(crate) async fn apps_read(
        &self,
        _params: AppsReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("apps/connectors have been removed"))
    }
}
