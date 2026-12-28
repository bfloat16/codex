//! Resolves selected execution environments for embedded TUI sessions.

use std::path::Path;

use codex_app_server_protocol::TurnEnvironmentParams;
use codex_exec_server::EnvironmentManager;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::LegacyAppPathString;
use color_eyre::eyre::WrapErr;

/// Builds explicit `thread/start` and `turn/start` environment selections when the
/// session targets a remote default environment or multiple environments (for example,
/// `--env a100-s04,local` to use a remote Linux server as primary while keeping local
/// Windows accessible via `environment_id: "local"`).
///
/// Returns `Ok(None)` for single local-only or disabled selections so local sessions
/// keep using the standard host `config.cwd` path unchanged.
pub(crate) async fn resolve_selected_environments(
    environment_manager: &EnvironmentManager,
    selected_ids: &[String],
    local_cwd: &Path,
    local_workspace_roots: &[AbsolutePathBuf],
    cli_cwd: Option<&Path>,
) -> color_eyre::Result<Option<Vec<TurnEnvironmentParams>>> {
    let target_ids: Vec<&str> = if selected_ids.is_empty() {
        let Some(default_id) = environment_manager.default_environment_id() else {
            return Ok(None);
        };
        vec![default_id]
    } else {
        let ids: Vec<&str> = selected_ids.iter().map(|id| id.trim()).collect();
        if ids.len() == 1 && ids[0].eq_ignore_ascii_case("none") {
            return Ok(None);
        }
        ids
    };

    if target_ids.len() == 1 {
        let Some(environment) = environment_manager.get_environment(target_ids[0]) else {
            return Ok(None);
        };
        if !environment.is_remote() {
            return Ok(None);
        }
    }

    let mut resolved = Vec::with_capacity(target_ids.len());
    for (index, environment_id) in target_ids.into_iter().enumerate() {
        let environment = environment_manager
            .get_environment(environment_id)
            .ok_or_else(|| {
                color_eyre::eyre::eyre!(
                    "environment `{environment_id}` is not configured in environments.toml"
                )
            })?;
        if environment.is_remote() {
            let cwd = if index == 0
                && let Some(cli_cwd) = cli_cwd
            {
                parse_remote_cwd(environment_id, cli_cwd)?
            } else {
                let info = environment.info().await.wrap_err_with(|| {
                    format!("failed to connect to remote environment `{environment_id}`")
                })?;
                let cwd_uri = info.cwd.or(info.user_home_dir).ok_or_else(|| {
                    color_eyre::eyre::eyre!(
                        "remote environment `{environment_id}` did not report a working directory; pass `-C <remote_path>` or `--cwd <remote_path>` to `codex exec-server`"
                    )
                })?;
                LegacyAppPathString::from_string(cwd_uri.inferred_native_path_string())
            };
            resolved.push(TurnEnvironmentParams {
                environment_id: environment_id.to_string(),
                cwd,
                runtime_workspace_roots: None,
            });
        } else {
            let runtime_workspace_roots = (!local_workspace_roots.is_empty()).then(|| {
                local_workspace_roots
                    .iter()
                    .map(|root| LegacyAppPathString::from_path(root.as_path()))
                    .collect()
            });
            resolved.push(TurnEnvironmentParams {
                environment_id: environment_id.to_string(),
                cwd: LegacyAppPathString::from_path(local_cwd),
                runtime_workspace_roots,
            });
        }
    }

    Ok(Some(resolved))
}

fn parse_remote_cwd(
    environment_id: &str,
    cli_cwd: &Path,
) -> color_eyre::Result<LegacyAppPathString> {
    let raw = LegacyAppPathString::from_path(cli_cwd);
    if raw.to_inferred_path_uri().is_none() {
        color_eyre::eyre::bail!(
            "invalid `-C` path `{raw}` for remote environment `{environment_id}`: expected an absolute POSIX (e.g. `/home/user/repo`) or Windows path"
        );
    }
    Ok(raw)
}

#[cfg(test)]
#[path = "remote_environment_tests.rs"]
mod tests;
