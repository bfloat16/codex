use super::*;

#[derive(Clone, Default)]
pub(crate) struct MarketplaceRequestProcessor;

impl MarketplaceRequestProcessor {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) async fn marketplace_add(
        &self,
        _params: MarketplaceAddParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugin marketplaces have been removed"))
    }

    pub(crate) async fn marketplace_remove(
        &self,
        _params: MarketplaceRemoveParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugin marketplaces have been removed"))
    }

    pub(crate) async fn marketplace_upgrade(
        &self,
        _params: MarketplaceUpgradeParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request("plugin marketplaces have been removed"))
    }
}
