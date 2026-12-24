use std::fs::File;
use std::io::Read;
use std::io::Seek;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::fd::FromRawFd;
use std::os::fd::OwnedFd;

use pretty_assertions::assert_eq;
use serial_test::serial;

use super::TerminalStderrGuard;
use super::finish;
use super::pause;
use super::resume;

struct CapturedStderr {
    saved_stderr: OwnedFd,
}

impl CapturedStderr {
    fn start(file: &File) -> std::io::Result<Self> {
        // SAFETY: dup returns a newly owned file descriptor on success.
        let saved_stderr = unsafe { libc::dup(libc::STDERR_FILENO) };
        if saved_stderr == -1 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: saved_stderr is a fresh descriptor returned by dup above.
        let saved_stderr = unsafe { OwnedFd::from_raw_fd(saved_stderr) };
        // SAFETY: both descriptors are valid for the duration of this call.
        if unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self { saved_stderr })
    }
}

impl Drop for CapturedStderr {
    fn drop(&mut self) {
        // SAFETY: saved_stderr remains owned for the duration of this call.
        let _ = unsafe { libc::dup2(self.saved_stderr.as_raw_fd(), libc::STDERR_FILENO) };
    }
}

fn write_stderr(message: &str) -> std::io::Result<()> {
    let mut stderr = std::io::stderr().lock();
    stderr.write_all(message.as_bytes())?;
    stderr.flush()
}

#[test]
#[serial]
fn suppresses_stderr_only_while_terminal_is_owned() -> std::io::Result<()> {
    let mut output = tempfile::tempfile()?;
    let capture = CapturedStderr::start(&output)?;

    let mut guard = TerminalStderrGuard::install_suppression()?;
    write_stderr("hidden while active\n")?;
    pause()?;
    write_stderr("visible while paused\n")?;
    resume()?;
    write_stderr("hidden after resume\n")?;
    finish()?;
    write_stderr("visible after finish\n")?;
    guard.recover_after_caught_panic()?;
    write_stderr("hidden after caught panic\n")?;
    finish()?;
    write_stderr("visible after recovered ownership\n")?;

    drop(capture);
    output.rewind()?;
    let mut captured = String::new();
    output.read_to_string(&mut captured)?;
    assert_eq!(
        captured,
        "visible while paused\nvisible after finish\nvisible after recovered ownership\n"
    );
    Ok(())
}

#[test]
#[serial]
fn preserves_stderr_when_already_redirected() -> std::io::Result<()> {
    let mut output = tempfile::tempfile()?;
    let capture = CapturedStderr::start(&output)?;

    let _guard = TerminalStderrGuard::install()?;
    write_stderr("visible while redirected\n")?;

    drop(capture);
    output.rewind()?;
    let mut captured = String::new();
    output.read_to_string(&mut captured)?;
    assert_eq!(captured, "visible while redirected\n");
    Ok(())
}
