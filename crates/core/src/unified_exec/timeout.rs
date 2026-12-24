//! Command execution timeout and background-task configuration.
//!
//! Centralizes foreground wait deadlines, maximum timeouts, and the kill-vs-background
//! toggle so `exec_command`, `write_stdin`, and tool schemas stay consistent.

use std::time::Duration;

/// Default foreground wait timeout before a non-TTY command auto-backgrounds (2 minutes).
pub(crate) const DEFAULT_EXEC_TIMEOUT_MS: u64 = 120_000;

/// Maximum configurable timeout for non-TTY commands (10 minutes).
pub(crate) const MAX_EXEC_TIMEOUT_MS: u64 = 600_000;

/// Default foreground wait for interactive TTY commands (10 seconds).
pub(crate) const DEFAULT_TTY_YIELD_TIME_MS: u64 = 10_000;

/// Minimum foreground wait time for any command or write.
pub(crate) const MIN_YIELD_TIME_MS: u64 = 250;

/// Windows initial exec_command yield floor to accommodate slower shell startup.
pub(crate) const WINDOWS_INITIAL_EXEC_YIELD_TIME_FLOOR_MS: u64 = 10_000;

/// Minimum wait time for an empty `write_stdin` poll.
pub(crate) const MIN_EMPTY_YIELD_TIME_MS: u64 = 5_000;

/// Maximum wait time for interactive TTY commands and non-empty `write_stdin` writes.
pub(crate) const MAX_YIELD_TIME_MS: u64 = 30_000;

/// Default ceiling for `background_terminal_max_timeout` config.
pub(crate) const DEFAULT_MAX_BACKGROUND_TERMINAL_TIMEOUT_MS: u64 = 300_000;

const DEFAULT_TIMEOUT_ENV: &str = "BASH_DEFAULT_TIMEOUT_MS";
const MAX_TIMEOUT_ENV: &str = "BASH_MAX_TIMEOUT_MS";
const DISABLE_BACKGROUND_TASKS_ENV: &str = "CODEX_DISABLE_BACKGROUND_TASKS";

/// What happens when a foreground command exceeds its timeout deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimeoutAction {
    /// Transition the running process to background management and return its task metadata.
    AutoBackground,
    /// Terminate the process tree and report a timeout exit code.
    Kill,
}

/// Returns the default non-TTY foreground timeout in milliseconds.
pub(crate) fn default_exec_timeout_ms() -> u64 {
    default_exec_timeout_ms_with(|key| std::env::var(key).ok())
}

/// Returns the maximum allowed non-TTY foreground timeout in milliseconds.
pub(crate) fn max_exec_timeout_ms() -> u64 {
    max_exec_timeout_ms_with(|key| std::env::var(key).ok())
}

/// Returns `true` when background command execution is disabled by environment policy.
pub(crate) fn is_background_tasks_disabled() -> bool {
    is_background_tasks_disabled_with(|key| std::env::var(key).ok())
}

pub(super) fn default_exec_timeout_ms_with(env_var: impl Fn(&str) -> Option<String>) -> u64 {
    parse_positive_u64(env_var(DEFAULT_TIMEOUT_ENV).as_deref()).unwrap_or(DEFAULT_EXEC_TIMEOUT_MS)
}

pub(super) fn max_exec_timeout_ms_with(env_var: impl Fn(&str) -> Option<String>) -> u64 {
    let default = default_exec_timeout_ms_with(&env_var);
    let configured =
        parse_positive_u64(env_var(MAX_TIMEOUT_ENV).as_deref()).unwrap_or(MAX_EXEC_TIMEOUT_MS);
    configured.max(default)
}

pub(super) fn is_background_tasks_disabled_with(env_var: impl Fn(&str) -> Option<String>) -> bool {
    env_var(DISABLE_BACKGROUND_TASKS_ENV)
        .as_deref()
        .is_some_and(is_env_truthy)
}

/// Resolves the foreground wait duration for an `exec_command` call.
pub(crate) fn resolve_exec_yield_time_ms(requested: Option<u64>, tty: bool) -> u64 {
    resolve_exec_yield_time_ms_with(requested, tty, cfg!(windows), |key| std::env::var(key).ok())
}

pub(super) fn resolve_exec_yield_time_ms_with(
    requested: Option<u64>,
    tty: bool,
    is_windows: bool,
    env_var: impl Fn(&str) -> Option<String>,
) -> u64 {
    let floor = if is_windows {
        WINDOWS_INITIAL_EXEC_YIELD_TIME_FLOOR_MS
    } else {
        MIN_YIELD_TIME_MS
    };
    if tty {
        requested
            .unwrap_or(DEFAULT_TTY_YIELD_TIME_MS)
            .clamp(floor, MAX_YIELD_TIME_MS)
    } else {
        let default = default_exec_timeout_ms_with(&env_var);
        let max = max_exec_timeout_ms_with(&env_var);
        requested.unwrap_or(default).clamp(floor, max)
    }
}

/// Resolves the wait duration for a `write_stdin` call.
pub(crate) fn resolve_write_stdin_yield_time_ms(
    requested: Option<u64>,
    is_empty_poll: bool,
    max_poll_timeout_ms: u64,
) -> u64 {
    if is_empty_poll {
        let max_wait = max_poll_timeout_ms.max(MIN_EMPTY_YIELD_TIME_MS);
        let default_wait = default_exec_timeout_ms().min(max_wait);
        requested
            .unwrap_or(default_wait)
            .clamp(MIN_EMPTY_YIELD_TIME_MS, max_wait)
    } else {
        requested
            .unwrap_or(MIN_YIELD_TIME_MS)
            .clamp(MIN_YIELD_TIME_MS, MAX_YIELD_TIME_MS)
    }
}

/// Formats a timeout duration cleanly for model-facing timeout messages.
pub(crate) fn format_timeout_duration(duration: Duration) -> String {
    let total_ms = duration.as_millis();
    if total_ms >= 60_000 && total_ms.is_multiple_of(60_000) {
        format!("{}m", total_ms / 60_000)
    } else if total_ms >= 1_000 && total_ms.is_multiple_of(1_000) {
        format!("{}s", total_ms / 1_000)
    } else {
        format!("{total_ms}ms")
    }
}

fn parse_positive_u64(raw: Option<&str>) -> Option<u64> {
    raw.and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|&value| value > 0)
}

fn is_env_truthy(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
#[path = "../../test/unified_exec/timeout_tests.rs"]
mod tests;
