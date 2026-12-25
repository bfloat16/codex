//! Process spawning, captured execution, and self-exec wrapper support via `mxc_sdk::v1`.

use std::collections::HashMap;
use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Duration;

use anyhow::Context;
use anyhow::Result;
use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_pty::ProcessDriver;
use codex_utils_pty::SpawnedProcess;
#[cfg(not(target_os = "windows"))]
use codex_utils_pty::TerminalSize;
use codex_utils_pty::spawn_from_driver;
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

/// Captured output returned by [`run_captured`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MxcCapturedOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

/// Spawn a live MXC-sandboxed process bridged into [`SpawnedProcess`].
pub fn spawn_process(spec: MxcSpawnSpec) -> Result<SpawnedProcess> {
    let request = build_container_request(&spec)?;

    #[cfg(not(target_os = "windows"))]
    if spec.tty {
        let pty_options = SpawnWithPtyOptions::default();
        match mxc_sdk::v1::spawn_with_pty(request.clone(), pty_options) {
            Ok(pty_process) => return Ok(bridge_mxc_pty_process(pty_process, spec.stdin_open)),
            Err(err) => {
                tracing::debug!(
                    "MXC PTY spawn unavailable ({err}); falling back to piped MXC spawn"
                );
            }
        }
    }

    let (process, driver_tty) = if cfg!(target_os = "windows") && spec.tty {
        let mut options = SpawnExtendedOptions::default();
        options.stdio = SpawnStdio::MergedPipes;
        let process = mxc_sdk::v1::spawn_with_extended_options(request, options)
            .map_err(|err| anyhow::anyhow!("MXC sandbox spawn failed: {err}"))?;
        // MergedPipes uses ordinary pipes rather than ConPTY; reporting tty=false
        // lets `ProcessHandle::signal(Interrupt)` terminate the process cleanly.
        (process, false)
    } else {
        let process = mxc_sdk::v1::spawn(request, SpawnOptions::default())
            .map_err(|err| anyhow::anyhow!("MXC sandbox spawn failed: {err}"))?;
        (process, spec.tty)
    };

    Ok(bridge_mxc_process(process, spec.stdin_open, driver_tty))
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

/// Run a command inside an MXC sandbox inheriting the caller's stdio handles.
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

#[derive(Debug, Serialize, Deserialize)]
struct MxcWrapperPayload {
    command: Vec<String>,
    cwd: PathBuf,
    sandbox_policy_cwd: PathBuf,
    workspace_roots: Vec<AbsolutePathBuf>,
    permission_profile: PermissionProfile,
    network_proxy_url: Option<String>,
}

/// Build arguments for self-invoking Codex as an MXC sandbox wrapper with inherited stdio.
pub fn create_wrapper_command_args(
    command: Vec<String>,
    cwd: PathBuf,
    sandbox_policy_cwd: PathBuf,
    workspace_roots: Vec<AbsolutePathBuf>,
    permission_profile: PermissionProfile,
    network_proxy_url: Option<String>,
) -> Result<Vec<String>> {
    let payload = MxcWrapperPayload {
        command,
        cwd,
        sandbox_policy_cwd,
        workspace_roots,
        permission_profile,
        network_proxy_url,
    };
    let encoded =
        serde_json::to_string(&payload).context("serialize MXC sandbox wrapper payload")?;
    Ok(vec![CODEX_MXC_SANDBOX_ARG1.to_string(), encoded])
}

/// Entrypoint invoked by `codex-arg0` when `argv[1] == CODEX_MXC_SANDBOX_ARG1`.
pub fn run_wrapper_main() -> ! {
    let exit_code = match run_wrapper_from_args() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("codex MXC sandbox wrapper error: {err:#}");
            1
        }
    };
    std::process::exit(exit_code);
}

fn run_wrapper_from_args() -> Result<i32> {
    let mut args = std::env::args().skip(1);
    let sentinel = args.next().context("missing MXC sandbox sentinel")?;
    anyhow::ensure!(
        sentinel == CODEX_MXC_SANDBOX_ARG1,
        "unexpected MXC sandbox sentinel: {sentinel}"
    );
    let payload_json = args.next().context("missing MXC sandbox wrapper payload")?;
    let payload: MxcWrapperPayload =
        serde_json::from_str(&payload_json).context("parse MXC sandbox wrapper payload")?;
    let env: HashMap<String, String> = std::env::vars().collect();
    run_inherited(MxcSpawnSpec {
        command: payload.command,
        cwd: payload.cwd,
        sandbox_policy_cwd: payload.sandbox_policy_cwd,
        workspace_roots: payload.workspace_roots,
        permission_profile: payload.permission_profile,
        env,
        timeout_ms: None,
        tty: false,
        stdin_open: true,
        network_proxy_url: payload.network_proxy_url,
    })
}

fn bridge_mxc_process(mut process: MxcProcess, stdin_open: bool, tty: bool) -> SpawnedProcess {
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

    #[cfg(not(windows))]
    let _ = tty;

    spawn_from_driver(ProcessDriver {
        writer_tx,
        stdout_rx,
        stderr_rx,
        exit_rx,
        terminator: Some(terminator),
        writer_handle,
        resizer: None,
        #[cfg(windows)]
        tty,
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
