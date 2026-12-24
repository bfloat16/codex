use std::collections::HashMap;
use std::sync::Arc;

use crate::config::Config;
use crate::environment_selection::ThreadEnvironments;
use codex_config::DEFAULT_MCP_SERVER_ENVIRONMENT_ID;
use codex_config::McpServerConfig;
use codex_exec_server::ExecutorCapabilityDiscoverySnapshot;
use codex_extension_api::ExtensionData;
use codex_extension_api::ExtensionDataInit;
use codex_extension_api::ExtensionRegistry;
use codex_extension_api::McpServerContribution;
use codex_extension_api::McpServerContributionContext;
use codex_extension_api::SelectedPluginSnapshot;
use codex_login::CodexAuth;
use codex_mcp::EffectiveMcpServer;
use codex_mcp::McpConfig;
use codex_mcp::McpEnvironmentAuthority;
use codex_mcp::McpServerRegistration;
use codex_mcp::McpToolCatalogCache;
use codex_mcp::configured_mcp_servers;
use codex_mcp::effective_mcp_servers;
use codex_protocol::capabilities::SelectedCapabilityRoot;
use codex_protocol::protocol::EnvironmentConfigState;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::TurnEnvironmentSelection;

/// MCP configuration and capability availability derived from the same inputs.
#[derive(Clone)]
pub(crate) struct McpRuntimeProjection {
    pub(crate) config: McpConfig,
    pub(crate) plugins_available: bool,
    pub(crate) selected_plugins: SelectedPluginSnapshot,
}

pub(crate) enum McpEnvironmentScope<'a> {
    /// Controller-level operations without an associated thread.
    HostOnly,
    /// Initial thread selections before the live environment store exists.
    Initial(&'a [TurnEnvironmentSelection]),
    /// Current attachment state for an existing thread.
    Live(&'a ThreadEnvironments),
}

pub(crate) struct McpThreadIdentity<'a> {
    pub(crate) session_source: &'a SessionSource,
    pub(crate) originator: &'a str,
    pub(crate) environments: McpEnvironmentScope<'a>,
}

enum OrderedMcpOverlay {
    Set(Box<McpServerRegistration>),
    Remove {
        contributor_id: &'static str,
        contribution_order: usize,
        name: String,
    },
}

#[derive(Clone)]
pub struct McpManager {
    extensions: Arc<ExtensionRegistry<Config>>,
    tool_catalog_cache: McpToolCatalogCache,
}

impl Default for McpManager {
    fn default() -> Self {
        Self::new()
    }
}

impl McpManager {
    pub fn new() -> Self {
        Self::new_with_extensions(codex_extension_api::empty_extension_registry())
    }

    /// Creates a manager that resolves host-installed MCP contributions.
    pub fn new_with_extensions(extensions: Arc<ExtensionRegistry<Config>>) -> Self {
        Self {
            extensions,
            tool_catalog_cache: McpToolCatalogCache::default(),
        }
    }

    pub fn tool_catalog_cache(&self) -> McpToolCatalogCache {
        self.tool_catalog_cache.clone()
    }

    /// Returns the MCP config after applying runtime-only extension overlays.
    pub async fn runtime_config(&self, config: &Config) -> McpConfig {
        self.runtime_config_with_context(
            McpServerContributionContext::global(config),
            McpEnvironmentScope::HostOnly,
        )
        .await
        .config
    }

    #[tracing::instrument(name = "mcp.runtime_config.project_for_step", skip_all)]
    pub(crate) async fn runtime_config_for_step(
        &self,
        config: &Config,
        thread_init: &ExtensionDataInit,
        thread_store: &ExtensionData,
        identity: McpThreadIdentity<'_>,
        ready_selected_capability_roots: &[SelectedCapabilityRoot],
        executor_capability_discovery: Option<&ExecutorCapabilityDiscoverySnapshot>,
    ) -> McpRuntimeProjection {
        self.runtime_config_with_context(
            McpServerContributionContext::for_step(
                config,
                thread_init,
                thread_store,
                identity.originator,
                ready_selected_capability_roots,
                executor_capability_discovery,
            )
            .with_session_source(identity.session_source),
            identity.environments,
        )
        .await
    }

    async fn runtime_config_with_context(
        &self,
        context: McpServerContributionContext<'_, Config>,
        environment_scope: McpEnvironmentScope<'_>,
    ) -> McpRuntimeProjection {
        let config = context.config();
        let mut overlays = Vec::new();
        let mut contribution_order = 0;
        for contributor in self.extensions.mcp_server_contributors() {
            for contribution in contributor.contribute(context).await {
                match contribution {
                    McpServerContribution::Set { name, config } => {
                        overlays.push(OrderedMcpOverlay::Set(Box::new(
                            McpServerRegistration::from_extension(
                                name,
                                contributor.id(),
                                contribution_order,
                                *config,
                            ),
                        )));
                    }
                    McpServerContribution::HostedApps { .. }
                    | McpServerContribution::SelectedPlugin { .. }
                    | McpServerContribution::SelectedPluginPackage { .. } => {}
                    McpServerContribution::Remove { name } => {
                        overlays.push(OrderedMcpOverlay::Remove {
                            contributor_id: contributor.id(),
                            contribution_order,
                            name,
                        });
                    }
                }
                contribution_order += 1;
            }
        }

        let mut mcp_config = config.to_mcp_config();
        let mut catalog = mcp_config.mcp_server_catalog.to_builder();
        for overlay in overlays {
            match overlay {
                OrderedMcpOverlay::Set(registration) => catalog.register(*registration),
                OrderedMcpOverlay::Remove {
                    contributor_id,
                    contribution_order,
                    name,
                } => catalog.remove_extension(name, contributor_id, contribution_order),
            }
        }
        let selections = match environment_scope {
            McpEnvironmentScope::HostOnly => None,
            McpEnvironmentScope::Initial(selections) => Some(selections.to_vec()),
            McpEnvironmentScope::Live(environments) => Some(environments.selections()),
        };
        let catalog = catalog.build_with_environment_authority(|environment_id| {
            let Some(selections) = selections.as_ref() else {
                return McpEnvironmentAuthority::Unrestricted;
            };
            let Some(selection) = selections
                .iter()
                .find(|selection| selection.environment_id == environment_id)
            else {
                return if environment_id == DEFAULT_MCP_SERVER_ENVIRONMENT_ID {
                    McpEnvironmentAuthority::Unrestricted
                } else {
                    McpEnvironmentAuthority::SelectedPluginsOnly
                };
            };

            match &selection.config {
                EnvironmentConfigState::FromThread => McpEnvironmentAuthority::Unrestricted,
                EnvironmentConfigState::Pending | EnvironmentConfigState::Failed(_) => {
                    McpEnvironmentAuthority::Unavailable
                }
                EnvironmentConfigState::Ready(config) => config
                    .mcp_policy
                    .as_ref()
                    .map_or(McpEnvironmentAuthority::Unrestricted, |policy| {
                        McpEnvironmentAuthority::Restricted(policy)
                    }),
            }
        });
        for conflict in catalog.conflicts() {
            tracing::warn!(
                server = conflict.name,
                outcome = ?conflict.outcome,
                contenders = ?conflict.contenders,
                "conflicting MCP server actions; using resolved catalog outcome"
            );
        }
        mcp_config.mcp_server_catalog = catalog;
        McpRuntimeProjection {
            config: mcp_config,
            plugins_available: false,
            selected_plugins: SelectedPluginSnapshot::default(),
        }
    }

    /// Returns config-backed servers without runtime contributions.
    pub async fn configured_servers(&self, config: &Config) -> HashMap<String, McpServerConfig> {
        let mcp_config = config.to_mcp_config();
        configured_mcp_servers(&mcp_config)
    }

    /// Returns configured and host-contributed servers before auth gating.
    pub async fn runtime_servers(&self, config: &Config) -> HashMap<String, McpServerConfig> {
        let mcp_config = self.runtime_config(config).await;
        configured_mcp_servers(&mcp_config)
    }

    /// Returns runtime servers after auth gating.
    pub async fn effective_servers(
        &self,
        config: &Config,
        auth: Option<&CodexAuth>,
    ) -> HashMap<String, EffectiveMcpServer> {
        let mcp_config = self.runtime_config(config).await;
        effective_mcp_servers(&mcp_config, auth)
    }
}
