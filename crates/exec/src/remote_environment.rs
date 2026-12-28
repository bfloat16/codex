//! Resolves default remote execution environment selections for `codex exec`.

use std::path::Path;

use anyhow::Context;
use codex_app_server_client::EnvironmentManager;
use codex_app_server_protocol::TurnEnvironmentParams;
use codex_utils_path_uri::LegacyAppPathString;

/// Builds explicit `thread/start` environment selections when the configured default
/// execution environment is remote (for example, a Linux `codex exec-server` reached
/// over SSH stdio from a Windows host).
///
/// Returns `Ok(None)` when execution is local or disabled.
pub(crate) async fn resolve_default_remote_environments(
    environment_manager: &EnvironmentManager,
    cli_cwd: Option<&Path>,
) -> anyhow::Result<Option<Vec<TurnEnvironmentParams>>> {
    let Some(environment_id) = environment_manager.default_environment_id() else {
        return Ok(None);
    };
    let Some(environment) = environment_manager.get_environment(environment_id) else {
        return Ok(None);
    };
    if !environment.is_remote() {
        return Ok(None);
    }

    let cwd = if let Some(cli_cwd) = cli_cwd {
        parse_remote_cwd(environment_id, cli_cwd)?
    } else {
        let info = environment.info().await.with_context(|| {
            format!("failed to connect to remote environment `{environment_id}`")
        })?;
        let cwd_uri = info.cwd.or(info.user_home_dir).ok_or_else(|| {
            anyhow::anyhow!(
                "remote environment `{environment_id}` did not report a working directory; pass `-C <remote_path>` or `--cwd <remote_path>` to `codex exec-server`"
            )
        })?;
        LegacyAppPathString::from_string(cwd_uri.inferred_native_path_string())
    };

    Ok(Some(vec![TurnEnvironmentParams {
        environment_id: environment_id.to_string(),
        cwd,
        runtime_workspace_roots: None,
    }]))
}

fn parse_remote_cwd(environment_id: &str, cli_cwd: &Path) -> anyhow::Result<LegacyAppPathString> {
    let raw = LegacyAppPathString::from_path(cli_cwd);
    if raw.to_inferred_path_uri().is_none() {
        anyhow::bail!(
            "invalid `-C` path `{raw}` for remote environment `{environment_id}`: expected an absolute POSIX (e.g. `/home/user/repo`) or Windows path"
        );
    }
    Ok(raw)
}

#[cfg(test)]
#[path = "remote_environment_tests.rs"]
mod tests;
