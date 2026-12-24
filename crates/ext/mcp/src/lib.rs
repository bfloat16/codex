use codex_core::config::Config;
use codex_extension_api::ExtensionRegistryBuilder;

#[cfg(test)]
#[path = "../test/event_stream_tests.rs"]
mod event_stream_tests;
mod stream_manager;

pub use stream_manager::McpEventStreamManager;
pub use stream_manager::McpEventStreamUpdate;

#[cfg(test)]
#[path = "../test/stream_manager_tests.rs"]
mod stream_manager_tests;

pub fn install(_builder: &mut ExtensionRegistryBuilder<Config>) {}

pub fn install_executor_plugins(
    _builder: &mut ExtensionRegistryBuilder<Config>,
    _environment_manager: std::sync::Arc<codex_exec_server::EnvironmentManager>,
) {
}
