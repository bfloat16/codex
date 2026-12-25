//! Process spawning, captured execution, and self-exec ConPTY/inherited-stdio
//! wrapper support via `mxc_sdk::v1`.

use std::collections::HashMap;
use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_pty::ProcessDriver;
use codex_utils_pty::SpawnedProcess;
#[cfg(not(target_os = "windows"))]
use codex_utils_pty::TerminalSize;
use codex_utils_pty::spawn_from_driver;
use mxc_sdk::v1::Error as MxcError;
use mxc_sdk::v1::ErrorCode as MxcErrorCode;
use mxc_sdk::v1::MxcProcess;
#[cfg(not(target_os = "windows"))]
use mxc_sdk::v1::MxcPtyProcess;
#[cfg(not(target_os = "windows"))]
use mxc_sdk::v1::MxcPtySize;
use mxc_sdk::v1::RunOptions;
use mxc_sdk::v1::SpawnExtendedOptions;
use mxc_sdk::v1::SpawnOptions;
use mxc_sdk::v1::SpawnStdio;
#[cfg(not(target_os = "windows"))]
use mxc_sdk::v1::SpawnWithPtyOptions;
use mxc_sdk::v1::WaitResult;
use serde::Deserialize;
use serde::Serialize;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use crate::CODEX_MXC_SANDBOX_ARG1;
use crate::MxcSpawnSpec;
use crate::policy::build_container_request;

const TIMEOUT_EXIT_CODE: i32 = 124;
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(10);

const WRAPPER_PAYLOAD_COUNT_ENV: &str = "CODEX_MXC_WRAPPER_PAYLOAD_COUNT";
const WRAPPER_PAYLOAD_CHUNK_PREFIX: &str = "CODEX_MXC_WRAPPER_PAYLOAD_";
// Keep each environment variable well below Windows' 32,767 UTF-16 char limit.
const WRAPPER_PAYLOAD_CHUNK_BYTES: usize = 16 * 1024;

#[cfg(windows)]
const WRAPPER_HOST_SETUP_ENV_ALLOWLIST: &[&str] = &[
    "APPDATA",
    "COMSPEC",
    "LOCALAPPDATA",
    "PATH",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "USERNAME",
    "USERPROFILE",
    "WINDIR",
];

#[cfg(not(windows))]
const WRAPPER_HOST_SETUP_ENV_ALLOWLIST: &[&str] = &[
    "HOME", "LANG", "LC_ALL", "PATH", "TEMP", "TMP", "TMPDIR", "USER",
];

/// Captured output returned by [`run_captured`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MxcCapturedOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

/// Prepared arguments and environment for self-invoking Codex as an MXC wrapper
/// (`codex --codex-run-as-mxc-sandbox`) with inherited stdio / ConPTY.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrapperLaunch {
    pub args: Vec<String>,
    pub env: HashMap<String, String>,
}

/// Spawn a live MXC-sandboxed process bridged into [`SpawnedProcess`].
///
/// On Windows, interactive PTY sessions (`spec.tty == true`) must be launched
/// through the caller's ConPTY + [`prepare_wrapper_launch`] (which enters
/// [`run_wrapper_main`] -> [`run_inherited`] with `SpawnStdio::Inherit`)
/// because MXC's `ProcessContainer` backend does not implement direct
/// `spawn_with_pty`.
pub fn spawn_process(spec: MxcSpawnSpec) -> Result<SpawnedProcess> {
    #[cfg(target_os = "windows")]
    if spec.tty {
        anyhow::bail!(
            "Windows MXC PTY execution must launch via the ConPTY wrapper (`prepare_wrapper_launch`)"
        );
    }

    let request = build_container_request(&spec)?;

    #[cfg(not(target_os = "windows"))]
    if spec.tty {
        let pty_process = mxc_sdk::v1::spawn_with_pty(request, SpawnWithPtyOptions::default())
            .map_err(|err| anyhow::anyhow!("MXC sandbox PTY spawn failed: {err}"))?;
        return Ok(bridge_mxc_pty_process(pty_process, spec.stdin_open));
    }

    let process = mxc_sdk::v1::spawn(request, SpawnOptions::default())
        .map_err(|err| anyhow::anyhow!("MXC sandbox spawn failed: {err}"))?;
    Ok(bridge_mxc_process(process, spec.stdin_open))
}

/// Run a command to completion inside an MXC sandbox and capture stdout/stderr.
pub fn run_captured(spec: MxcSpawnSpec) -> Result<MxcCapturedOutput> {
    let request = build_container_request(&spec)?;
    let result = mxc_sdk::v1::run(request, RunOptions::default())
        .map_err(|err| anyhow::anyhow!("MXC sandbox execution failed: {err}"))?;
    let (exit_code, timed_out) = match result.outcome {
        WaitResult::Exited(code) => (code, false),
        WaitResult::TimedOut => (TIMEOUT_EXIT_CODE, true),
    };
    Ok(MxcCapturedOutput {
        exit_code,
        stdout: result.stdout,
        stderr: result.stderr,
        timed_out,
    })
}

/// Run a command inside an MXC sandbox inheriting the caller's stdio handles
/// (including an outer ConPTY on Windows).
pub fn run_inherited(spec: MxcSpawnSpec) -> Result<i32> {
    let request = build_container_request(&spec)?;
    let mut options = SpawnExtendedOptions::default();
    options.stdio = SpawnStdio::Inherit;
    let mut process = mxc_sdk::v1::spawn_with_extended_options(request, options)
        .map_err(|err| anyhow::anyhow!("MXC sandbox inherited spawn failed: {err}"))?;
    match process
        .wait()
        .context("waiting for MXC sandboxed process")?
    {
        WaitResult::Exited(code) => Ok(code),
        WaitResult::TimedOut => Ok(TIMEOUT_EXIT_CODE),
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct MxcWrapperPayload {
    command: Vec<String>,
    cwd: PathBuf,
    sandbox_policy_cwd: PathBuf,
    workspace_roots: Vec<AbsolutePathBuf>,
    permission_profile: PermissionProfile,
    env: HashMap<String, String>,
    timeout_ms: Option<u32>,
    network_proxy_url: Option<String>,
}

/// Build arguments and chunked environment transport for self-invoking Codex as
/// an MXC sandbox wrapper with inherited stdio / ConPTY.
///
/// The outer wrapper process receives only the host startup variables needed
/// for `codex.exe` and `mxc-sdk` initialization plus the chunked payload, while
/// the inner sandboxed workload receives `spec.env` verbatim.
pub fn prepare_wrapper_launch(spec: &MxcSpawnSpec) -> Result<WrapperLaunch> {
    let mut payload_env = spec.env.clone();
    scrub_wrapper_payload_env(&mut payload_env);
    let payload = MxcWrapperPayload {
        command: spec.command.clone(),
        cwd: spec.cwd.clone(),
        sandbox_policy_cwd: spec.sandbox_policy_cwd.clone(),
        workspace_roots: spec.workspace_roots.clone(),
        permission_profile: spec.permission_profile.clone(),
        env: payload_env,
        timeout_ms: spec.timeout_ms,
        network_proxy_url: spec.network_proxy_url.clone(),
    };
    let mut wrapper_env = collect_wrapper_host_env(&spec.env);
    encode_wrapper_payload(&payload, &mut wrapper_env)?;
    Ok(WrapperLaunch {
        args: vec![CODEX_MXC_SANDBOX_ARG1.to_string()],
        env: wrapper_env,
    })
}

fn collect_wrapper_host_env(child_env: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for (key, value) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        if WRAPPER_HOST_SETUP_ENV_ALLOWLIST
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
        {
            env.insert(key, value.to_string_lossy().into_owned());
        }
    }
    // Preserve any explicit allowlisted startup var from child_env if missing on host.
    for (key, value) in child_env {
        if WRAPPER_HOST_SETUP_ENV_ALLOWLIST
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
            && !env
                .keys()
                .any(|existing| existing.eq_ignore_ascii_case(key))
        {
            env.insert(key.clone(), value.clone());
        }
    }
    env
}

fn encode_wrapper_payload(
    payload: &MxcWrapperPayload,
    env: &mut HashMap<String, String>,
) -> Result<()> {
    // Scrub any pre-existing transport keys first so stale chunks cannot bleed through.
    scrub_wrapper_payload_env(env);
    let json = serde_json::to_vec(payload).context("serialize MXC sandbox wrapper payload")?;
    let encoded = BASE64.encode(json);
    let chunks: Vec<&str> = encoded
        .as_bytes()
        .chunks(WRAPPER_PAYLOAD_CHUNK_BYTES)
        .map(|chunk| {
            // Base64 output is strictly ASCII, so chunk boundaries are always valid UTF-8.
            std::str::from_utf8(chunk).expect("base64 chunk is ASCII")
        })
        .collect();
    env.insert(
        WRAPPER_PAYLOAD_COUNT_ENV.to_string(),
        chunks.len().to_string(),
    );
    for (index, chunk) in chunks.into_iter().enumerate() {
        env.insert(
            format!("{WRAPPER_PAYLOAD_CHUNK_PREFIX}{index}"),
            chunk.to_string(),
        );
    }
    Ok(())
}

pub(crate) fn decode_wrapper_payload(env: &mut HashMap<String, String>) -> Result<MxcSpawnSpec> {
    let count_raw = remove_env_case_insensitive(env, WRAPPER_PAYLOAD_COUNT_ENV)
        .context("missing MXC sandbox wrapper payload count")?;
    let count: usize = count_raw
        .parse()
        .context("invalid MXC sandbox wrapper payload count")?;
    anyhow::ensure!(count > 0, "empty MXC sandbox wrapper payload");

    let mut encoded = String::new();
    for index in 0..count {
        let key = format!("{WRAPPER_PAYLOAD_CHUNK_PREFIX}{index}");
        let chunk = remove_env_case_insensitive(env, &key)
            .with_context(|| format!("missing MXC sandbox wrapper payload chunk {index}"))?;
        encoded.push_str(&chunk);
    }
    scrub_wrapper_payload_env(env);

    let json = BASE64
        .decode(encoded.as_bytes())
        .context("decode base64 MXC sandbox wrapper payload")?;
    let payload: MxcWrapperPayload =
        serde_json::from_slice(&json).context("parse MXC sandbox wrapper payload")?;
    Ok(MxcSpawnSpec {
        command: payload.command,
        cwd: payload.cwd,
        sandbox_policy_cwd: payload.sandbox_policy_cwd,
        workspace_roots: payload.workspace_roots,
        permission_profile: payload.permission_profile,
        env: payload.env,
        timeout_ms: payload.timeout_ms,
        tty: false,
        stdin_open: true,
        network_proxy_url: payload.network_proxy_url,
    })
}

fn scrub_wrapper_payload_env(env: &mut HashMap<String, String>) {
    env.retain(|key, _| {
        !key.eq_ignore_ascii_case(WRAPPER_PAYLOAD_COUNT_ENV)
            && !key
                .to_ascii_uppercase()
                .starts_with(WRAPPER_PAYLOAD_CHUNK_PREFIX)
    });
}

fn remove_env_case_insensitive(env: &mut HashMap<String, String>, target: &str) -> Option<String> {
    let matched_key = env
        .keys()
        .find(|key| key.eq_ignore_ascii_case(target))
        .cloned()?;
    env.remove(&matched_key)
}

/// Distinct diagnostic exit codes for MXC launcher failures (aligned with
/// upstream Codex PR #68664) so parent processes can tell launcher errors apart
/// from ordinary command exit codes.
pub(crate) fn spawn_exit_code(error: &MxcError) -> i32 {
    if error.operation.as_deref() == Some("CreateProcessSecurityEnvironment") {
        if let Some(code) = error.native_code.as_deref()
            && let Some(hex) = code.strip_prefix("0x8007")
            && hex.len() == 4
            && let Ok(win32) = u16::from_str_radix(hex, 16)
        {
            return 1_100_000 + i32::from(win32);
        }
        return 1_000_006;
    }

    match error.code {
        MxcErrorCode::BackendUnavailable => 1_000_002,
        MxcErrorCode::PolicyValidation => 1_000_003,
        MxcErrorCode::MalformedRequest => 1_000_004,
        _ => 1_000_005,
    }
}

/// Entrypoint invoked by `codex-arg0` when `argv[1] == CODEX_MXC_SANDBOX_ARG1`.
pub fn run_wrapper_main() -> ! {
    if !crate::is_available() {
        eprintln!("codex MXC sandbox launcher: native MXC is unavailable on this host");
        std::process::exit(1_000_002);
    }
    let spec = match decode_wrapper_from_process_env() {
        Ok(spec) => spec,
        Err(err) => {
            eprintln!("codex MXC sandbox launcher: {err:#}");
            std::process::exit(1_000_001);
        }
    };
    let request = match build_container_request(&spec) {
        Ok(request) => request,
        Err(err) => {
            eprintln!("codex MXC sandbox launcher: {err:#}");
            std::process::exit(1_000_001);
        }
    };
    let mut options = SpawnExtendedOptions::default();
    options.stdio = SpawnStdio::Inherit;
    let mut process = match mxc_sdk::v1::spawn_with_extended_options(request, options) {
        Ok(process) => process,
        Err(err) => {
            eprintln!("codex MXC sandbox launcher: {err}");
            std::process::exit(spawn_exit_code(&err));
        }
    };
    let exit_code = match process.wait() {
        Ok(WaitResult::Exited(code)) => code,
        Ok(WaitResult::TimedOut) => TIMEOUT_EXIT_CODE,
        Err(err) => {
            eprintln!("codex MXC sandbox launcher: waiting for child failed: {err}");
            1
        }
    };
    std::process::exit(exit_code);
}

fn decode_wrapper_from_process_env() -> Result<MxcSpawnSpec> {
    let mut args = std::env::args().skip(1);
    let sentinel = args.next().context("missing MXC sandbox sentinel")?;
    anyhow::ensure!(
        sentinel == CODEX_MXC_SANDBOX_ARG1,
        "unexpected MXC sandbox sentinel: {sentinel}"
    );
    let mut env: HashMap<String, String> = std::env::vars().collect();
    decode_wrapper_payload(&mut env)
}

fn bridge_mxc_process(mut process: MxcProcess, stdin_open: bool) -> SpawnedProcess {
    let stdin = process.take_stdin();
    let stdout = process.take_stdout();
    let stderr = process.take_stderr();
    let stdout_closer = process.stdout_closer();
    let stderr_closer = process.stderr_closer();

    let (writer_tx, writer_handle) = spawn_stdin_writer(stdin, stdin_open);
    let stdout_rx = spawn_stream_reader(stdout);
    let stderr_rx = stderr.map(|stream| spawn_stream_reader(Some(stream)));

    let shared_process = Arc::new(StdMutex::new(Some(process)));
    let kill_process = Arc::clone(&shared_process);
    let terminator: Box<dyn FnMut() + Send + Sync> = Box::new(move || {
        if let Ok(mut guard) = kill_process.lock()
            && let Some(proc_ref) = guard.as_mut()
        {
            let _ = proc_ref.kill();
        }
        if let Some(closer) = stdout_closer.as_ref() {
            closer.close();
        }
        if let Some(closer) = stderr_closer.as_ref() {
            closer.close();
        }
    });

    let (exit_tx, exit_rx) = oneshot::channel::<i32>();
    let wait_process = Arc::clone(&shared_process);
    std::thread::spawn(move || {
        let code = loop {
            let status = {
                let Ok(mut guard) = wait_process.lock() else {
                    break -1;
                };
                let Some(proc_ref) = guard.as_mut() else {
                    break -1;
                };
                proc_ref.try_wait()
            };
            match status {
                Ok(Some(code)) => break code,
                Ok(None) => std::thread::sleep(WAIT_POLL_INTERVAL),
                Err(err) if err.kind() == std::io::ErrorKind::TimedOut => break TIMEOUT_EXIT_CODE,
                Err(_) => break -1,
            }
        };
        // Drop the MXC process handle so underlying pipe write ends close and readers see EOF.
        if let Ok(mut guard) = wait_process.lock()
            && let Some(mut finished) = guard.take()
        {
            let _ = finished.wait();
        }
        let _ = exit_tx.send(code);
    });

    spawn_from_driver(ProcessDriver {
        writer_tx,
        stdout_rx,
        stderr_rx,
        exit_rx,
        terminator: Some(terminator),
        writer_handle,
        resizer: None,
        #[cfg(windows)]
        tty: false,
    })
}

#[cfg(not(target_os = "windows"))]
fn bridge_mxc_pty_process(process: MxcPtyProcess, stdin_open: bool) -> SpawnedProcess {
    let writer = process.take_writer().ok();
    let reader = process.try_clone_reader().ok();
    let stdout_closer = process.stdout_closer();

    let (writer_tx, writer_handle) = spawn_stdin_writer(writer, stdin_open);
    let stdout_rx = spawn_stream_reader(reader);

    let shared_process = Arc::new(process);
    let kill_process = Arc::clone(&shared_process);
    let kill_closer = stdout_closer.clone();
    let terminator: Box<dyn FnMut() + Send + Sync> = Box::new(move || {
        let _ = kill_process.kill();
        if let Some(closer) = kill_closer.as_ref() {
            closer.close();
        }
    });

    let resize_process = Arc::clone(&shared_process);
    let resizer = Box::new(move |size: TerminalSize| {
        resize_process
            .resize(MxcPtySize {
                rows: size.rows,
                cols: size.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| anyhow::anyhow!("MXC PTY resize failed: {err}"))
    });

    let (exit_tx, exit_rx) = oneshot::channel::<i32>();
    let wait_process = Arc::clone(&shared_process);
    let wait_closer = stdout_closer;
    std::thread::spawn(move || {
        let code = match wait_process.wait() {
            Ok(WaitResult::Exited(code)) => code,
            Ok(WaitResult::TimedOut) => TIMEOUT_EXIT_CODE,
            Err(_) => -1,
        };
        if let Some(closer) = wait_closer.as_ref() {
            closer.close();
        }
        let _ = exit_tx.send(code);
    });

    spawn_from_driver(ProcessDriver {
        writer_tx,
        stdout_rx,
        stderr_rx: None,
        exit_rx,
        terminator: Some(terminator),
        writer_handle,
        resizer: Some(resizer),
    })
}

fn spawn_stdin_writer(
    stdin: Option<Box<dyn Write + Send>>,
    stdin_open: bool,
) -> (mpsc::Sender<Vec<u8>>, Option<tokio::task::JoinHandle<()>>) {
    let (writer_tx, mut writer_rx) = mpsc::channel::<Vec<u8>>(128);
    if !stdin_open {
        // Drop stdin immediately so the child observes EOF rather than blocking on input.
        drop(stdin);
        return (writer_tx, None);
    }
    let Some(mut stdin) = stdin else {
        return (writer_tx, None);
    };
    // Drive blocking writes on a dedicated OS thread rather than
    // `tokio::task::block_in_place` so `current_thread` Tokio runtimes work.
    std::thread::spawn(move || {
        while let Some(bytes) = writer_rx.blocking_recv() {
            if stdin.write_all(&bytes).is_err() || stdin.flush().is_err() {
                break;
            }
        }
    });
    (writer_tx, None)
}

fn spawn_stream_reader(stream: Option<Box<dyn Read + Send>>) -> broadcast::Receiver<Vec<u8>> {
    let (tx, rx) = broadcast::channel::<Vec<u8>>(256);
    if let Some(mut reader) = stream {
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let _ = tx.send(buf[..n].to_vec());
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
    }
    rx
}
