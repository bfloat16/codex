//! Translates Codex [`PermissionProfile`] policies into `mxc_sdk::v1::ContainerRequest`.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::sync::OnceLock;

use anyhow::Result;
use anyhow::ensure;
use codex_protocol::permissions::FileSystemSandboxKind;
use codex_protocol::permissions::FileSystemSandboxPolicy;
use codex_protocol::permissions::NetworkSandboxPolicy;
#[cfg(windows)]
use mxc_sdk::v1::ClipboardPolicy;
use mxc_sdk::v1::ContainerRequest;
use mxc_sdk::v1::Containment;
use mxc_sdk::v1::FilesystemPolicy;
use mxc_sdk::v1::NetworkAction;
use mxc_sdk::v1::NetworkEgressPolicy;
use mxc_sdk::v1::NetworkIngressPolicy;
use mxc_sdk::v1::NetworkPolicy;
use mxc_sdk::v1::NetworkRuntimeConfig;
#[cfg(windows)]
use mxc_sdk::v1::UiPolicy;
use mxc_sdk::v1::policy::filesystem::FilesystemPolicyResult;
use mxc_sdk::v1::policy::filesystem::ToolsPolicyContainerType;
use mxc_sdk::v1::policy::filesystem::ToolsPolicyOptions;
use mxc_sdk::v1::policy::filesystem::available_tools_policy;
use mxc_sdk::v1::policy::filesystem::temporary_files_policy;
use mxc_sdk::v1::policy::filesystem::user_profile_policy;

use crate::MxcSpawnSpec;

/// Returns `true` when the filesystem policy forbids all writes (strict read-only).
pub fn is_strict_read_only(
    file_system_policy: &FileSystemSandboxPolicy,
    sandbox_policy_cwd: &Path,
) -> bool {
    matches!(file_system_policy.kind, FileSystemSandboxKind::Restricted)
        && !file_system_policy.has_full_disk_write_access()
        && file_system_policy
            .get_writable_roots_with_cwd(sandbox_policy_cwd)
            .is_empty()
}

/// Build an `mxc_sdk::v1::ContainerRequest` enforcing `spec.permission_profile`.
pub fn build_container_request(spec: &MxcSpawnSpec) -> Result<ContainerRequest> {
    ensure!(
        !spec.command.is_empty(),
        "MXC sandbox command must not be empty"
    );

    let command_line = encode_command_line(&spec.command);
    let env_pairs: Vec<(String, String)> = spec
        .env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let (file_system_policy, network_policy) = spec.permission_profile.to_runtime_permissions();
    let filesystem = build_filesystem_policy(
        &file_system_policy,
        &spec.command,
        &spec.cwd,
        &spec.sandbox_policy_cwd,
        &spec.workspace_roots,
        &env_pairs,
    );
    let network = build_network_policy(network_policy, spec.network_proxy_url.as_deref());

    let mut request = ContainerRequest::new(command_line);
    request.containment = Containment::Process;
    request.filesystem = Some(filesystem);
    request.network = Some(network);
    #[cfg(windows)]
    {
        // Windows executables linking user32.dll (e.g. codex.exe fs-helper,
        // PowerShell, Python) fail with STATUS_DLL_INIT_FAILED (0xC0000142)
        // when Win32k syscalls are completely disabled. Keep clipboard and
        // input injection denied while permitting DLL initialization inside
        // container-isolated UI.
        request.ui = Some(UiPolicy {
            disable: false,
            clipboard: ClipboardPolicy::None,
            allow_input_injection: false,
        });
    }
    request.timeout_ms = spec.timeout_ms;
    request.working_directory = Some(spec.cwd.to_string_lossy().into_owned());
    request.environment = Some(env_pairs);
    request.inherit_default_environment = Some(true);
    Ok(request)
}

fn build_filesystem_policy(
    file_system_policy: &FileSystemSandboxPolicy,
    command: &[String],
    cwd: &Path,
    sandbox_policy_cwd: &Path,
    workspace_roots: &[codex_utils_absolute_path::AbsolutePathBuf],
    env_pairs: &[(String, String)],
) -> FilesystemPolicy {
    let strict_read_only = is_strict_read_only(file_system_policy, sandbox_policy_cwd);
    let writable_roots = file_system_policy.get_writable_roots_with_cwd(sandbox_policy_cwd);
    let unreadable_roots = file_system_policy.get_unreadable_roots_with_cwd(sandbox_policy_cwd);

    let denied_paths: Vec<String> = dedup_paths(
        unreadable_roots
            .iter()
            .map(|p| p.as_path().to_string_lossy().into_owned()),
    );
    let denied_keys: Vec<String> = denied_paths.iter().map(|p| normalize_key(p)).collect();

    let tools_fragment = cached_available_tools_policy(env_pairs);
    let profile_fragment = user_profile_policy(Some(env_pairs));

    let mut readonly_raw: Vec<String> = Vec::new();
    let mut readwrite_raw: Vec<String> = Vec::new();

    // Always grant discovered tool/SDK/profile directories read-only so shells,
    // git, rg, python, node, cargo, etc. can launch inside the sandbox.
    readonly_raw.extend(tools_fragment.readonly_paths);
    readonly_raw.extend(profile_fragment.readonly_paths);

    // Ensure the target executable (and sibling DLLs / assets) can be mapped.
    if let Some(program) = command.first() {
        let program_path = Path::new(program);
        if program_path.is_absolute() {
            readonly_raw.push(program.clone());
            if let Some(parent) = program_path.parent() {
                readonly_raw.push(parent.to_string_lossy().into_owned());
            }
        }
    }

    // Include readable roots resolved from the Codex filesystem policy.
    // `get_readable_roots_with_cwd` intentionally returns an empty Vec when
    // full-disk read is enabled, so materialize the host read roots explicitly
    // for MXC's allowlist model.
    if file_system_policy.has_full_disk_read_access() {
        readonly_raw.extend(full_disk_read_roots(cwd, sandbox_policy_cwd));
    } else {
        #[cfg(windows)]
        if file_system_policy.include_platform_defaults() {
            readonly_raw.extend(windows_platform_read_roots(env_pairs));
        }
        for root in file_system_policy.get_readable_roots_with_cwd(sandbox_policy_cwd) {
            readonly_raw.push(root.as_path().to_string_lossy().into_owned());
        }
    }
    readonly_raw.push(cwd.to_string_lossy().into_owned());
    readonly_raw.push(sandbox_policy_cwd.to_string_lossy().into_owned());
    for root in workspace_roots {
        readonly_raw.push(root.as_path().to_string_lossy().into_owned());
    }

    if strict_read_only {
        // Strict read-only: NEVER grant any readwrite_paths (not even temp dirs
        // or shell history), guaranteeing read-only mode can strictly only read.
    } else if file_system_policy.has_full_disk_write_access() {
        readwrite_raw.extend(full_disk_read_roots(cwd, sandbox_policy_cwd));
        readwrite_raw.push(cwd.to_string_lossy().into_owned());
        readwrite_raw.push(sandbox_policy_cwd.to_string_lossy().into_owned());
        for root in workspace_roots {
            readwrite_raw.push(root.as_path().to_string_lossy().into_owned());
        }
        let temp_fragment = temporary_files_policy(Some(env_pairs));
        readwrite_raw.extend(temp_fragment.readwrite_paths);
        readwrite_raw.extend(tools_fragment.readwrite_paths);
    } else {
        for writable in &writable_roots {
            readwrite_raw.push(writable.root.as_path().to_string_lossy().into_owned());
            for ro_subpath in &writable.read_only_subpaths {
                readonly_raw.push(ro_subpath.as_path().to_string_lossy().into_owned());
            }
        }
        readwrite_raw.extend(tools_fragment.readwrite_paths);
        let temp_fragment = temporary_files_policy(Some(env_pairs));
        for tmp_path in temp_fragment.readwrite_paths {
            if writable_roots.iter().any(|w| {
                normalize_key(&w.root.as_path().to_string_lossy()) == normalize_key(&tmp_path)
            }) {
                readwrite_raw.push(tmp_path);
            }
        }
    }

    let readwrite_paths = dedup_paths(
        readwrite_raw
            .into_iter()
            .filter(|p| !is_path_denied(&normalize_key(p), &denied_keys)),
    );
    let rw_set: HashSet<String> = readwrite_paths.iter().map(|p| normalize_key(p)).collect();
    let readonly_paths = dedup_paths(readonly_raw.into_iter().filter(|p| {
        let key = normalize_key(p);
        !is_path_denied(&key, &denied_keys) && !rw_set.contains(&key)
    }));

    FilesystemPolicy {
        readwrite_paths,
        readonly_paths,
        denied_paths,
        clear_policy_on_exit: Some(true),
    }
}

/// Resolves the managed HTTP network proxy URL to pass into MXC's
/// `NetworkRuntimeConfig.network_proxy`, preferring explicit `HTTP_PROXY` /
/// `HTTPS_PROXY` environment entries and falling back to the first managed
/// loopback port when provided.
pub fn resolve_network_proxy_url(
    env: &HashMap<String, String>,
    loopback_ports: &[u16],
) -> Option<String> {
    for key in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
        if let Some((_, value)) = env
            .iter()
            .find(|(k, _)| k.as_str() == key)
            .filter(|(_, v)| !v.trim().is_empty())
        {
            return Some(value.trim().to_string());
        }
    }
    loopback_ports
        .first()
        .map(|port| format!("http://127.0.0.1:{port}"))
}

fn build_network_policy(
    network_policy: NetworkSandboxPolicy,
    network_proxy_url: Option<&str>,
) -> NetworkPolicy {
    if let Some(url) = network_proxy_url
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        // All MXC backends (Windows ProcessContainer, Linux Bubblewrap, macOS
        // Seatbelt) require proxy-only mode to keep direct egress denied with
        // no direct allow/deny rules so traffic is forced through the proxy.
        // Windows ProcessContainer requires `ingress.default = Allow` and
        // `ingress.host_loopback = Allow` to reach Codex's local loopback
        // proxy, while Linux Bubblewrap handles host-loopback proxy routing
        // internally via slirp and rejects both `Allow` flags.
        let ingress_action = if cfg!(windows) {
            NetworkAction::Allow
        } else {
            NetworkAction::Deny
        };
        return NetworkPolicy {
            egress: Some(NetworkEgressPolicy {
                default: Some(NetworkAction::Deny),
                ..Default::default()
            }),
            ingress: Some(NetworkIngressPolicy {
                default: Some(ingress_action),
                host_loopback: Some(ingress_action),
            }),
            runtime_config: Some(NetworkRuntimeConfig {
                network_proxy: Some(url.to_string()),
            }),
        };
    }

    match network_policy {
        NetworkSandboxPolicy::Restricted => NetworkPolicy {
            egress: Some(NetworkEgressPolicy {
                default: Some(NetworkAction::Deny),
                ..Default::default()
            }),
            ingress: Some(NetworkIngressPolicy {
                default: Some(NetworkAction::Deny),
                host_loopback: Some(NetworkAction::Deny),
            }),
            runtime_config: None,
        },
        NetworkSandboxPolicy::Enabled => NetworkPolicy {
            egress: Some(NetworkEgressPolicy {
                default: Some(NetworkAction::Allow),
                ..Default::default()
            }),
            // Linux Bubblewrap rejects `ingress.default = Allow` and
            // `ingress.host_loopback = Allow` in its private network namespace.
            ingress: Some(NetworkIngressPolicy {
                default: Some(NetworkAction::Deny),
                host_loopback: Some(if cfg!(windows) {
                    NetworkAction::Allow
                } else {
                    NetworkAction::Deny
                }),
            }),
            runtime_config: None,
        },
    }
}

/// Encode an argv slice into the command-line string expected by the host MXC backend:
/// - Windows (`ProcessContainer`): direct `CreateProcessW` / `CommandLineToArgvW` syntax
/// - Unix (`Bubblewrap` / `Seatbelt`): `/bin/sh -c` `exec` with POSIX single-quoting
pub fn encode_command_line(argv: &[String]) -> String {
    if cfg!(windows) {
        encode_windows_command_line(argv)
    } else {
        encode_posix_exec_command(argv)
    }
}

pub(crate) fn encode_windows_command_line(argv: &[String]) -> String {
    // `cmd.exe /c <script>` and `cmd.exe /k <script>` do not follow MSVC
    // `CommandLineToArgvW` backslash-quote escaping for the trailing script:
    // backslash-escaping `"` turns it into a literal `\"`. Pass the script
    // verbatim after `/c` (matching Windows `cmd.exe` parsing rules).
    if is_cmd_exe_shell_command(argv) {
        let mut parts = Vec::with_capacity(argv.len());
        for arg in &argv[..argv.len() - 1] {
            parts.push(quote_windows_arg(arg));
        }
        let script = &argv[argv.len() - 1];
        // `cmd.exe /c` strips the first and last `"` if the script begins and
        // ends with `"` and contains internal quotes (e.g. `"C:\Program Files\a.exe" "b"`).
        // Wrapping in an extra outer pair of quotes preserves the inner quotes.
        if script.starts_with('"')
            && script.ends_with('"')
            && script.len() >= 2
            && script[1..script.len() - 1].contains('"')
        {
            parts.push(format!("\"{script}\""));
        } else {
            parts.push(script.clone());
        }
        return parts.join(" ");
    }

    argv.iter()
        .map(|arg| quote_windows_arg(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_cmd_exe_shell_command(argv: &[String]) -> bool {
    if argv.len() < 3 {
        return false;
    }
    let exe_name = Path::new(&argv[0])
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&argv[0]);
    if !exe_name.eq_ignore_ascii_case("cmd") && !exe_name.eq_ignore_ascii_case("cmd.exe") {
        return false;
    }
    let flag = &argv[argv.len() - 2];
    flag.eq_ignore_ascii_case("/c") || flag.eq_ignore_ascii_case("/k")
}

fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\x0b' | '"'))
    {
        return arg.to_string();
    }

    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                out.push('\\');
            }
            out.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
            out.push(ch);
            backslashes = 0;
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

pub(crate) fn encode_posix_exec_command(argv: &[String]) -> String {
    let mut out = String::from("exec");
    for arg in argv {
        out.push(' ');
        out.push('\'');
        for ch in arg.chars() {
            if ch == '\'' {
                out.push_str("'\\''");
            } else {
                out.push(ch);
            }
        }
        out.push('\'');
    }
    out
}

fn dedup_paths(paths: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in paths {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = normalize_key(trimmed);
        if seen.insert(key) {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[cfg(windows)]
pub(crate) fn is_inaccessible_volume_error(error: &std::io::Error) -> bool {
    // Windows assigns drive letters even when media is absent, unrecognized,
    // not ready, or locked by BitLocker (matching upstream Codex PRs #67791 and #70390).
    const ERROR_NOT_READY: u32 = 21;
    const ERROR_GEN_FAILURE: u32 = 31;
    const ERROR_DEV_NOT_EXIST: u32 = 55;
    const ERROR_UNRECOGNIZED_VOLUME: u32 = 1005;
    const ERROR_NO_MEDIA_IN_DRIVE: u32 = 1112;
    const FVE_E_LOCKED_VOLUME: u32 = 0x8031_0000;
    matches!(
        error.raw_os_error().map(|code| code as u32),
        Some(
            ERROR_NOT_READY
                | ERROR_GEN_FAILURE
                | ERROR_DEV_NOT_EXIST
                | ERROR_UNRECOGNIZED_VOLUME
                | ERROR_NO_MEDIA_IN_DRIVE
                | FVE_E_LOCKED_VOLUME
        )
    )
}

#[cfg(windows)]
fn full_disk_read_roots(cwd: &Path, sandbox_policy_cwd: &Path) -> Vec<String> {
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_RAMDISK: u32 = 6;
    unsafe extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }
    let mask = unsafe { GetLogicalDrives() };
    let mut roots = Vec::new();
    for index in 0..26u32 {
        if (mask & (1 << index)) == 0 {
            continue;
        }
        let letter = (b'A' + index as u8) as char;
        let wide = [letter as u16, b':' as u16, b'\\' as u16, 0];
        let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if drive_type != DRIVE_FIXED && drive_type != DRIVE_RAMDISK {
            continue;
        }
        let root = format!("{letter}:\\");
        if let Err(err) = std::fs::read_dir(&root)
            && is_inaccessible_volume_error(&err)
        {
            continue;
        }
        roots.push(root);
    }
    // Include explicit UNC volume roots (e.g. `\\server\share`) when cwd lives on a share.
    for path in [cwd, sandbox_policy_cwd] {
        if let Some(unc_root) = unc_volume_root(path) {
            roots.push(unc_root);
        }
    }
    roots
}

#[cfg(windows)]
pub(crate) fn unc_volume_root(path: &Path) -> Option<String> {
    use std::path::Component;
    use std::path::Prefix;

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => Some(format!(
            r"\\{}\{}",
            server.to_string_lossy(),
            share.to_string_lossy()
        )),
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) fn windows_platform_read_roots(env_pairs: &[(String, String)]) -> Vec<String> {
    let mut roots = Vec::new();
    for key in [
        "SystemRoot",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
    ] {
        let candidate = env_pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty() && Path::new(v).is_absolute())
            .or_else(|| {
                std::env::var(key)
                    .ok()
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty() && Path::new(v).is_absolute())
            });
        if let Some(value) = candidate {
            roots.push(value);
        }
    }
    roots
}

#[cfg(not(windows))]
fn full_disk_read_roots(_cwd: &Path, _sandbox_policy_cwd: &Path) -> Vec<String> {
    vec!["/".to_string()]
}

fn cached_available_tools_policy(env_pairs: &[(String, String)]) -> FilesystemPolicyResult {
    static CACHE: OnceLock<Mutex<HashMap<String, FilesystemPolicyResult>>> = OnceLock::new();
    let path_key = env_pairs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("")
        .to_string();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(&path_key)
    {
        return cached.clone();
    }
    let tool_options = if cfg!(windows) {
        ToolsPolicyOptions {
            container_type: Some(ToolsPolicyContainerType::ProcessContainer),
        }
    } else {
        ToolsPolicyOptions::default()
    };
    let result = available_tools_policy(Some(env_pairs), tool_options);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 32 {
            guard.clear();
        }
        guard.insert(path_key, result.clone());
    }
    result
}

fn is_path_denied(candidate_key: &str, denied_keys: &[String]) -> bool {
    denied_keys.iter().any(|denied| {
        if candidate_key == denied {
            return true;
        }
        if denied == "/" {
            return candidate_key.starts_with('/');
        }
        candidate_key
            .strip_prefix(denied.as_str())
            .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
    })
}

fn normalize_key(path: &str) -> String {
    if cfg!(windows) {
        path.trim_end_matches(['\\', '/']).to_ascii_lowercase()
    } else if path == "/" {
        "/".to_string()
    } else {
        path.trim_end_matches('/').to_string()
    }
}
