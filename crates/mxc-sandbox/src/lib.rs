//! Cross-platform MXC (`microsoft/mxc` `mxc-sdk`) sandbox adapter.
//!
//! Translates Codex's [`PermissionProfile`] into an `mxc_sdk::v1::ContainerRequest`
//! and executes commands inside the host's native MXC process sandbox:
//! - Windows: `ProcessContainer` (PSEC)
//! - Linux: `Bubblewrap`
//! - macOS: `Seatbelt`

mod policy;
mod spawn;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;

pub use policy::build_container_request;
pub use policy::encode_command_line;
pub use policy::is_strict_read_only;
pub use policy::resolve_network_proxy_url;
pub use spawn::MxcCapturedOutput;
pub use spawn::create_wrapper_command_args;
pub use spawn::run_captured;
pub use spawn::run_inherited;
pub use spawn::run_wrapper_main;
pub use spawn::spawn_process;

/// Internal argv[1] sentinel used when Codex self-invokes to run a helper
/// command inside an MXC sandbox with inherited stdio.
pub const CODEX_MXC_SANDBOX_ARG1: &str = "--codex-run-as-mxc-sandbox";

static MXC_AVAILABLE: OnceLock<bool> = OnceLock::new();

/// Typed launch inputs for executing a command inside an MXC sandbox.
#[derive(Clone, Debug)]
pub struct MxcSpawnSpec {
    pub command: Vec<String>,
    pub cwd: PathBuf,
    pub sandbox_policy_cwd: PathBuf,
    pub workspace_roots: Vec<AbsolutePathBuf>,
    pub permission_profile: PermissionProfile,
    pub env: HashMap<String, String>,
    pub timeout_ms: Option<u32>,
    pub tty: bool,
    pub stdin_open: bool,
    pub network_proxy_url: Option<String>,
}

/// Whether the host can execute commands inside an MXC native process sandbox
/// (`ProcessContainer`/PSEC on Windows, `Bubblewrap` on Linux, `Seatbelt` on macOS).
pub fn is_available() -> bool {
    *MXC_AVAILABLE.get_or_init(probe_host_availability)
}

fn probe_host_availability() -> bool {
    let probe_cmd = if cfg!(windows) {
        "cmd.exe /c exit 0"
    } else {
        "true"
    };
    let request = mxc_sdk::v1::ContainerRequest::new(probe_cmd);
    match mxc_sdk::v1::probe(Some(&request)) {
        Ok(report) => report.error.is_none() && report.tier.is_some(),
        Err(_) => false,
    }
}

#[cfg(test)]
#[path = "../test/policy_tests.rs"]
mod tests;
