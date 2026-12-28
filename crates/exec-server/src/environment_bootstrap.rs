use std::collections::HashSet;

use codex_http_client::HttpClientFactory;

use crate::EnvironmentManager;
use crate::ExecServerError;
use crate::ExecServerRuntimePaths;
use crate::LOCAL_ENVIRONMENT_ID;
use crate::REMOTE_ENVIRONMENT_ID;
use crate::environment_provider::EnvironmentDefault;
use crate::environment_provider::EnvironmentProviderSnapshot;
use crate::remote::NoiseRendezvousEnvironmentConfig;

#[derive(Debug)]
pub(crate) enum PreparedEnvironmentSource {
    Noise(NoiseRendezvousEnvironmentConfig),
    Snapshot(EnvironmentProviderSnapshot),
}

/// Holds discovered execution environments before their HTTP policy is resolved.
///
/// Preparing environments does not start remote connections. Callers can inspect
/// the default environment to choose config-loading behavior and then build the
/// manager with the effective outbound HTTP policy.
#[derive(Debug)]
pub struct PreparedEnvironmentManager {
    pub(crate) source: PreparedEnvironmentSource,
}

impl PreparedEnvironmentManager {
    /// Validates an ordered list of environment ids and restricts the prepared manager
    /// to those environments, setting the first entry as the default (primary) environment.
    ///
    /// When `environment_ids` is empty, restricts the prepared manager to its configured
    /// default environment alone so unselected entries in `environments.toml` are not
    /// automatically attached to sessions (for example, local sessions stay purely local
    /// when `default = "local"`).
    ///
    /// Accepts `"local"` (when local execution is enabled), `"none"` (case-insensitive,
    /// must be the sole entry) to disable default environment access, or any configured
    /// environment ids from `environments.toml`.
    pub fn select_environments(
        &mut self,
        environment_ids: &[String],
    ) -> Result<(), ExecServerError> {
        if environment_ids.is_empty() {
            if let PreparedEnvironmentSource::Snapshot(snapshot) = &mut self.source {
                match &snapshot.default {
                    EnvironmentDefault::Disabled => {
                        snapshot.include_local = false;
                        snapshot.environments.clear();
                    }
                    EnvironmentDefault::EnvironmentId(default_id) => {
                        let default_is_local = default_id == LOCAL_ENVIRONMENT_ID;
                        snapshot.include_local = snapshot.include_local && default_is_local;
                        snapshot
                            .environments
                            .retain(|(configured_id, _)| configured_id == default_id);
                    }
                }
            }
            return Ok(());
        }

        let mut normalized = Vec::with_capacity(environment_ids.len());
        let mut seen = HashSet::with_capacity(environment_ids.len());
        for raw_id in environment_ids {
            let environment_id = raw_id.trim();
            if environment_id.is_empty() {
                return Err(ExecServerError::Protocol(
                    "environment id cannot be empty".to_string(),
                ));
            }
            if !seen.insert(environment_id) {
                return Err(ExecServerError::Protocol(format!(
                    "duplicate environment id `{environment_id}` in `--env`"
                )));
            }
            normalized.push(environment_id);
        }

        if normalized
            .iter()
            .any(|environment_id| environment_id.eq_ignore_ascii_case("none"))
        {
            if normalized.len() > 1 {
                return Err(ExecServerError::Protocol(
                    "environment `none` cannot be combined with other environments".to_string(),
                ));
            }
            match &mut self.source {
                PreparedEnvironmentSource::Noise(_) => {
                    return Err(ExecServerError::Protocol(format!(
                        "environment `none` is not configured (available: {REMOTE_ENVIRONMENT_ID})"
                    )));
                }
                PreparedEnvironmentSource::Snapshot(snapshot) => {
                    snapshot.default = EnvironmentDefault::Disabled;
                    snapshot.include_local = false;
                    snapshot.environments.clear();
                    return Ok(());
                }
            }
        }

        match &mut self.source {
            PreparedEnvironmentSource::Noise(_) => {
                for environment_id in &normalized {
                    if *environment_id != REMOTE_ENVIRONMENT_ID {
                        return Err(ExecServerError::Protocol(format!(
                            "environment `{environment_id}` is not configured (available: {REMOTE_ENVIRONMENT_ID})"
                        )));
                    }
                }
                Ok(())
            }
            PreparedEnvironmentSource::Snapshot(snapshot) => {
                for environment_id in &normalized {
                    let is_local =
                        snapshot.include_local && *environment_id == LOCAL_ENVIRONMENT_ID;
                    let is_remote = snapshot
                        .environments
                        .iter()
                        .any(|(configured_id, _)| configured_id == environment_id);
                    if !is_local && !is_remote {
                        let mut available = Vec::new();
                        if snapshot.include_local {
                            available.push(LOCAL_ENVIRONMENT_ID);
                        }
                        available.extend(snapshot.environments.iter().map(|(id, _)| id.as_str()));
                        let available_display = if available.is_empty() {
                            "none".to_string()
                        } else {
                            available.join(", ")
                        };
                        return Err(ExecServerError::Protocol(format!(
                            "environment `{environment_id}` is not configured in environments.toml (available: {available_display})"
                        )));
                    }
                }
                let mut available_remote = std::mem::take(&mut snapshot.environments);
                let mut selected_remote = Vec::with_capacity(normalized.len());
                for environment_id in &normalized {
                    if *environment_id == LOCAL_ENVIRONMENT_ID {
                        continue;
                    }
                    if let Some(pos) = available_remote
                        .iter()
                        .position(|(configured_id, _)| configured_id == environment_id)
                    {
                        selected_remote.push(available_remote.swap_remove(pos));
                    }
                }
                snapshot.include_local =
                    snapshot.include_local && normalized.contains(&LOCAL_ENVIRONMENT_ID);
                snapshot.environments = selected_remote;
                snapshot.default = EnvironmentDefault::EnvironmentId(normalized[0].to_string());
                Ok(())
            }
        }
    }

    /// Returns whether the discovered default environment is remote.
    pub fn default_environment_is_remote(&self) -> bool {
        match &self.source {
            PreparedEnvironmentSource::Noise(_) => true,
            PreparedEnvironmentSource::Snapshot(snapshot) => match &snapshot.default {
                EnvironmentDefault::Disabled => false,
                EnvironmentDefault::EnvironmentId(default_id) => snapshot
                    .environments
                    .iter()
                    .any(|(environment_id, _)| environment_id == default_id),
            },
        }
    }

    /// Builds the manager and starts remote connections using the supplied policy.
    pub fn build(
        self,
        local_runtime_paths: Option<ExecServerRuntimePaths>,
        http_client_factory: HttpClientFactory,
    ) -> Result<EnvironmentManager, ExecServerError> {
        match self.source {
            PreparedEnvironmentSource::Noise(config) => {
                EnvironmentManager::from_noise_environment_config(
                    config,
                    local_runtime_paths,
                    http_client_factory,
                )
            }
            PreparedEnvironmentSource::Snapshot(snapshot) => EnvironmentManager::from_snapshot(
                snapshot,
                local_runtime_paths,
                http_client_factory,
            ),
        }
    }
}

#[cfg(test)]
#[path = "../test/environment_bootstrap_tests.rs"]
mod tests;
