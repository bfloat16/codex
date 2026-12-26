use std::collections::HashMap;

pub const CREDENTIAL_BROKER_ACTIVE_ENV_KEY: &str = "CODEX_NETWORK_PROXY_CREDENTIAL_BROKER_ACTIVE";
pub(crate) const BROKERED_CREDENTIALS_ENV_KEY: &str = "CODEX_NETWORK_PROXY_BROKERED_CREDENTIALS";

pub fn brokered_credential_dummy_env_keys(_env: &HashMap<String, String>) -> Vec<String> {
    Vec::new()
}

pub fn brokered_credential_binding_env_keys(
    _env: &HashMap<String, String>,
) -> impl Iterator<Item = &'static str> {
    std::iter::empty()
}

pub fn credential_broker_provider_context_env_keys() -> impl Iterator<Item = &'static str> {
    std::iter::empty()
}

pub fn is_credential_broker_provider_env_key(_key: &str) -> bool {
    false
}

pub fn brokered_credential_env_keys(
    _env: &HashMap<String, String>,
) -> impl Iterator<Item = &'static str> {
    std::iter::empty()
}
