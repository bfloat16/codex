//! Resolve a default shell under the same dedicated account and filesystem policy
//! as the local turn. A cached host path alone cannot establish that it runs.
use super::TurnEnvironmentSnapshot;
use super::TurnEnvironmentState;
use crate::config::Config;
use crate::shell::Shell;
use crate::shell::ShellType;
use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::EnvironmentConfig;
use codex_sandboxing::resolve_windows_elevated_filesystem_overrides;
use codex_shell_command::shell_detect::windows_shell_candidates;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use codex_windows_sandbox::CaptureResult;
use codex_windows_sandbox::ElevatedSandboxProfileCaptureRequest;
use codex_windows_sandbox::WindowsSandboxProxySettingsMode;
use codex_windows_sandbox::run_windows_sandbox_capture_for_permission_profile_elevated;
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::sync::OnceCell;

#[derive(Clone, PartialEq)]
struct ProbeContext {
    cwd: PathUri,
    home: AbsolutePathBuf,
    config: EnvironmentConfig,
    proxy_enforced: bool,
}

struct VerifiedShell {
    shell: Shell,
    version: Option<(u16, u16)>,
}

/// A single successful selection per thread. A change in permissions, environment
/// or cwd requires a fresh launch. Transient failures are retried next turn.
#[derive(Default)]
pub(crate) struct ShellProbe(Mutex<Option<ProbeEntry>>);

struct ProbeEntry {
    key: ProbeContext,
    result: Arc<OnceCell<VerifiedShell>>,
}

impl ShellProbe {
    pub(crate) async fn resolve(
        &self,
        mut snapshot: TurnEnvironmentSnapshot,
        config: &Config,
    ) -> TurnEnvironmentSnapshot {
        for state in &mut snapshot.environments {
            let TurnEnvironmentState::Ready(env) = state else {
                continue;
            };
            if env.environment.is_remote()
                || env.config().windows_sandbox_level != WindowsSandboxLevel::Elevated
                || !matches!(env.permission_profile(), PermissionProfile::Managed { .. })
            {
                continue;
            }
            let context = ProbeContext {
                cwd: env.cwd().clone(),
                home: config.codex_home.clone(),
                config: env.config().clone(),
                proxy_enforced: config
                    .permissions
                    .network
                    .as_ref()
                    .is_some_and(crate::config::NetworkProxySpec::enabled)
                    || env.config().network_policy.is_some(),
            };
            let result = {
                let mut cache = self.0.lock().await;
                match cache.as_ref() {
                    Some(entry) if entry.key == context => Arc::clone(&entry.result),
                    _ => {
                        let result = Arc::new(OnceCell::new());
                        *cache = Some(ProbeEntry {
                            key: context.clone(),
                            result: Arc::clone(&result),
                        });
                        result
                    }
                }
            };
            let verified = result
                .get_or_try_init(|| async move {
                    tokio::task::spawn_blocking(move || context.run()).await?
                })
                .await;
            match verified {
                Ok(verified) => {
                    env.shell = Some(verified.shell.clone());
                    env.sandbox_shell_version = verified.version;
                }
                Err(error) => {
                    tracing::warn!(%error, "Windows sandbox shell check failed");
                    env.shell = None;
                    env.sandbox_shell_version = None;
                }
            }
        }
        snapshot
    }
}

impl ProbeContext {
    fn run(&self) -> anyhow::Result<VerifiedShell> {
        let candidates = windows_shell_candidates();
        if !codex_windows_sandbox::sandbox_setup_is_complete(self.home.as_path()) {
            anyhow::bail!("Complete Windows sandbox setup before running shell commands");
        }
        let cwd = self.cwd.to_abs_path()?;
        let roots = self
            .config
            .workspace_roots
            .iter()
            .map(PathUri::to_abs_path)
            .collect::<Result<Vec<_>, _>>()?;
        let permissions = self
            .config
            .permission_profile
            .permission_profile()
            .clone()
            .materialize_project_roots_with_workspace_roots(&roots);
        let overrides = resolve_windows_elevated_filesystem_overrides(&permissions, &cwd)
            .map_err(anyhow::Error::msg)?;
        let mut env_map = crate::exec_env::create_env(
            &self.config.shell_environment_policy,
            /*thread_id*/ None,
        );
        env_map.retain(|key, _| {
            !key.eq_ignore_ascii_case("BASH_ENV") && !key.eq_ignore_ascii_case("ENV")
        });
        let overrides = overrides.as_ref();
        select_shell(candidates.into_iter().map(Shell::from), |command| {
            run_windows_sandbox_capture_for_permission_profile_elevated(
                ElevatedSandboxProfileCaptureRequest {
                    permission_profile: &permissions,
                    workspace_roots: &roots,
                    codex_home: self.home.as_path(),
                    command,
                    cwd: cwd.as_path(),
                    env_map: env_map.clone(),
                    timeout_ms: Some(3000),
                    cancellation: None,
                    use_private_desktop: self.config.windows_sandbox_private_desktop,
                    proxy_enforced: self.proxy_enforced,
                    proxy_settings_mode: WindowsSandboxProxySettingsMode::Preserve,
                    network_proxy_restricting_sid: None,
                    read_roots_override: overrides.and_then(|o| o.read_roots_override.as_deref()),
                    read_roots_include_platform_defaults: overrides
                        .is_some_and(|o| o.read_roots_include_platform_defaults),
                    write_roots_override: overrides.and_then(|o| o.write_roots_override.as_deref()),
                    deny_read_paths_override: overrides
                        .map_or(&[], |o| &o.additional_deny_read_paths),
                    deny_write_paths_override: overrides
                        .map_or(&[], |o| &o.additional_deny_write_paths),
                },
            )
        })
    }
}

fn select_shell(
    candidates: impl Iterator<Item = Shell>,
    mut capture: impl FnMut(Vec<String>) -> anyhow::Result<CaptureResult>,
) -> anyhow::Result<VerifiedShell> {
    for shell in candidates {
        let args: &[&str] = match shell.shell_type {
            ShellType::Bash => &["--noprofile", "--norc", "-c", "printf codex-shell-ok"],
            ShellType::PowerShell => &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$PSVersionTable.PSVersion.ToString()",
            ],
            ShellType::Cmd => &["/d", "/c", "echo codex-shell-ok"],
            ShellType::Zsh | ShellType::Sh => continue,
        };
        let mut command = vec![shell.shell_path.to_string_lossy().into_owned()];
        command.extend(args.iter().map(|arg| (*arg).to_owned()));
        let output = match capture(command) {
            Ok(output) if !output.timed_out && output.exit_code == 0 => output,
            Ok(output) => {
                tracing::debug!(path = %shell.shell_path.display(), code = output.exit_code, timeout = output.timed_out, "shell probe failed");
                continue;
            }
            Err(error) => {
                tracing::debug!(path = %shell.shell_path.display(), %error, "shell probe launch failed");
                continue;
            }
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let version = if shell.shell_type == ShellType::PowerShell {
            let mut parts = text.trim().split('.').map(str::parse::<u16>);
            let (Some(Ok(major)), Some(Ok(minor))) = (parts.next(), parts.next()) else {
                continue;
            };
            let pwsh = shell.windows_name() == "pwsh";
            if (pwsh && major != 7) || (!pwsh && (major, minor) != (5, 1)) {
                continue;
            }
            Some((major, minor))
        } else if text.trim() == "codex-shell-ok" {
            None
        } else {
            continue;
        };
        tracing::debug!(path = %shell.shell_path.display(), "selected Windows sandbox shell");
        return Ok(VerifiedShell { shell, version });
    }
    anyhow::bail!(
        "No usable Git Bash, PowerShell 7, Windows PowerShell 5.1 or CMD in the Windows sandbox"
    )
}

#[cfg(test)]
#[path = "windows_shell_tests.rs"]
mod tests;
