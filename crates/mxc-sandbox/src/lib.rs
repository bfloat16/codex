//! Native MXC (`microsoft/mxc` `mxc-sdk`) Windows sandbox adapter.
//!
//! Translates Codex's [`PermissionProfile`] into an `mxc_sdk::v1::ContainerRequest`
//! and executes commands inside Windows's native MXC `ProcessContainer` (PSEC)
//! sandbox:
//! - Non-interactive (`tty = false`): direct in-process `mxc_sdk::v1::spawn`
//!   with separate live stdout/stderr pipes.
//! - Interactive (`tty = true`) and direct-spawn helpers: self-exec wrapper
//!   (`--codex-run-as-mxc-sandbox`) attached to a caller-owned ConPTY, which
//!   launches MXC with `SpawnStdio::Inherit`.

mod policy;
mod spawn;

use std::collections::HashMap;
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::OnceLock;

use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;

pub use policy::build_container_request;
pub use policy::encode_command_line;
pub use policy::is_strict_read_only;
pub use policy::resolve_network_proxy_url;
pub use spawn::MxcCapturedOutput;
pub use spawn::WrapperLaunch;
pub use spawn::prepare_wrapper_launch;
pub use spawn::run_captured;
pub use spawn::run_inherited;
pub use spawn::run_wrapper_main;
pub use spawn::spawn_process;

// The ETW functions used by `tracelogging` are documented Advapi32 exports on
// both Windows toolchains; 1.2.3 leaves their import library to the application.
#[cfg(windows)]
#[link(name = "advapi32")]
unsafe extern "system" {}

/// Internal argv[1] sentinel used when Codex self-invokes to run a command or
/// helper inside an MXC sandbox with inherited stdio (including ConPTY).
pub const CODEX_MXC_SANDBOX_ARG1: &str = "--codex-run-as-mxc-sandbox";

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

/// Whether the host can create a native MXC process security environment (PSEC).
///
/// Matches upstream Codex: returns `true` only on Windows hosts where
/// `mxc_sdk::v1::probe(None)` succeeds with `probes.base_container_api_present`,
/// deliberately excluding MXC's legacy AppContainer fallback backends.
/// Non-Windows platforms return `false` so Linux and macOS continue using their
/// native Codex sandboxes (`LinuxSeccomp` / `MacosSeatbelt`).
pub fn is_available() -> bool {
    #[cfg(windows)]
    {
        static USABLE: OnceLock<bool> = OnceLock::new();
        *USABLE.get_or_init(|| {
            mxc_sdk::v1::probe(/*request*/ None)
                .is_ok_and(|probe| probe.error.is_none() && probe.probes.base_container_api_present)
        })
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(test)]
#[path = "../test/policy_tests.rs"]
mod tests;
