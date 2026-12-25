use std::collections::HashMap;
use std::path::Path;

use anyhow::Context;
use anyhow::Result;
use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_pty::SpawnedProcess;
use codex_utils_pty::TerminalSize;

use crate::SandboxType;
use crate::WindowsSandboxFilesystemOverrides;
use crate::WindowsSandboxProxySettingsMode;
use crate::terminal_queries::respond_to_terminal_queries;

/// Windows-specific inputs for an executor-native process spawn.
// TODO(anp): Reconcile Windows backend and desktop copies with the supplied sandbox
// context (TurnEnvironment::sandbox_context for turns), preserving this launch snapshot.
pub struct WindowsSandboxSpawnRequest<'a> {
    pub permission_profile: &'a PermissionProfile,
    pub workspace_roots: &'a [AbsolutePathBuf],
    pub windows_sandbox_level: WindowsSandboxLevel,
    pub proxy_enforced: bool,
    pub network_proxy_restricting_sid: Option<&'a str>,
    pub proxy_settings_mode: WindowsSandboxProxySettingsMode,
    pub filesystem_overrides: Option<&'a WindowsSandboxFilesystemOverrides>,
    pub use_private_desktop: bool,
}

/// MXC-specific inputs for an executor-native MXC process spawn.
pub struct MxcSandboxSpawnRequest<'a> {
    pub permission_profile: &'a PermissionProfile,
    pub sandbox_policy_cwd: &'a Path,
    pub workspace_roots: &'a [AbsolutePathBuf],
    pub network_proxy_url: Option<&'a str>,
    pub wrapper_exe: Option<&'a Path>,
}

/// Executor-native process launch request shared by local and exec-server execution.
pub struct SpawnRequest<'a> {
    pub command: &'a [String],
    pub cwd: &'a Path,
    pub env: &'a HashMap<String, String>,
    pub arg0: &'a Option<String>,
    pub sandbox: SandboxType,
    pub windows_sandbox: Option<WindowsSandboxSpawnRequest<'a>>,
    pub mxc_sandbox: Option<MxcSandboxSpawnRequest<'a>>,
    pub tty: bool,
    pub stdin_open: bool,
    pub inherited_fds: &'a [i32],
}

/// Spawn a process using the backend selected by the prepared sandbox request.
pub async fn spawn_process(request: SpawnRequest<'_>) -> Result<SpawnedProcess> {
    let tty = request.tty;
    let finish_spawn = |spawned| {
        if tty {
            respond_to_terminal_queries(spawned)
        } else {
            spawned
        }
    };

    if request.sandbox == SandboxType::Mxc {
        let mxc = request
            .mxc_sandbox
            .context("missing MXC sandbox spawn request")?;
        let spec = codex_mxc_sandbox::MxcSpawnSpec {
            command: request.command.to_vec(),
            cwd: request.cwd.to_path_buf(),
            sandbox_policy_cwd: mxc.sandbox_policy_cwd.to_path_buf(),
            workspace_roots: mxc.workspace_roots.to_vec(),
            permission_profile: mxc.permission_profile.clone(),
            env: request.env.clone(),
            timeout_ms: None,
            tty: request.tty,
            stdin_open: request.stdin_open,
            network_proxy_url: mxc.network_proxy_url.map(str::to_owned),
        };
        #[cfg(target_os = "windows")]
        if request.tty {
            // Windows MXC `ProcessContainer` does not implement `spawn_with_pty`
            // directly, so attach our own ConPTY to the Codex self-exec MXC
            // wrapper, which launches MXC with `SpawnStdio::Inherit`.
            let wrapper_exe = match mxc.wrapper_exe {
                Some(path) => path.to_path_buf(),
                None => std::env::current_exe()
                    .context("resolve Codex executable for Windows MXC ConPTY wrapper")?,
            };
            let launch = codex_mxc_sandbox::prepare_wrapper_launch(&spec)?;
            let wrapper_program = wrapper_exe.to_string_lossy().into_owned();
            return codex_utils_pty::pty::spawn_process(
                &wrapper_program,
                &launch.args,
                request.cwd,
                &launch.env,
                &None,
                TerminalSize::default(),
                request.inherited_fds,
            )
            .await
            .map(finish_spawn);
        }
        return codex_mxc_sandbox::spawn_process(spec).map(finish_spawn);
    }

    if request.sandbox == SandboxType::WindowsRestrictedToken {
        #[cfg(target_os = "windows")]
        {
            let windows = request
                .windows_sandbox
                .context("missing Windows sandbox spawn request")?;
            let codex_home = codex_utils_home_dir::find_codex_home()
                .context("windows sandbox: failed to resolve codex_home")?;
            let empty_paths = &[];
            let overrides = windows.filesystem_overrides;

            return codex_windows_sandbox::spawn_windows_sandbox_session_for_level(
                codex_windows_sandbox::WindowsSandboxSessionRequest {
                    permission_profile: windows.permission_profile,
                    workspace_roots: windows.workspace_roots,
                    codex_home: codex_home.as_path(),
                    command: request.command.to_vec(),
                    cwd: request.cwd,
                    env_map: request.env.clone(),
                    windows_sandbox_level: windows.windows_sandbox_level,
                    proxy_enforced: windows.proxy_enforced,
                    network_proxy_restricting_sid: windows
                        .network_proxy_restricting_sid
                        .map(str::to_owned),
                    proxy_settings_mode: windows.proxy_settings_mode,
                    timeout_ms: None,
                    read_roots_override: overrides
                        .and_then(|value| value.read_roots_override.as_deref()),
                    read_roots_include_platform_defaults: overrides
                        .is_some_and(|value| value.read_roots_include_platform_defaults),
                    write_roots_override: overrides
                        .and_then(|value| value.write_roots_override.as_deref()),
                    deny_read_paths_override: overrides.map_or(empty_paths, |value| {
                        value.additional_deny_read_paths.as_slice()
                    }),
                    deny_write_paths_override: overrides.map_or(empty_paths, |value| {
                        value.additional_deny_write_paths.as_slice()
                    }),
                    tty: request.tty,
                    stdin_open: request.stdin_open,
                    use_private_desktop: windows.use_private_desktop,
                },
            )
            .await
            .map(finish_spawn);
        }

        #[cfg(not(target_os = "windows"))]
        anyhow::bail!("Windows sandbox process spawn is unavailable on this platform");
    }

    let (program, args) = request
        .command
        .split_first()
        .context("missing program for process spawn")?;
    let spawned = if tty {
        codex_utils_pty::pty::spawn_process(
            program,
            args,
            request.cwd,
            request.env,
            request.arg0,
            TerminalSize::default(),
            request.inherited_fds,
        )
        .await
    } else if request.stdin_open {
        codex_utils_pty::pipe::spawn_process(
            program,
            args,
            request.cwd,
            request.env,
            request.arg0,
            request.inherited_fds,
        )
        .await
    } else {
        codex_utils_pty::pipe::spawn_process_no_stdin(
            program,
            args,
            request.cwd,
            request.env,
            request.arg0,
            request.inherited_fds,
        )
        .await
    };
    spawned.map(finish_spawn)
}
