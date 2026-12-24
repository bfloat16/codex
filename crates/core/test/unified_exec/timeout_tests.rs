use super::*;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

fn env_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    move |key| map.get(key).cloned()
}

#[test]
fn default_and_max_timeouts_respect_env_and_invariant() {
    assert_eq!(
        default_exec_timeout_ms_with(env_lookup(&[])),
        DEFAULT_EXEC_TIMEOUT_MS
    );
    assert_eq!(
        max_exec_timeout_ms_with(env_lookup(&[])),
        MAX_EXEC_TIMEOUT_MS
    );

    assert_eq!(
        default_exec_timeout_ms_with(env_lookup(&[("BASH_DEFAULT_TIMEOUT_MS", "45000")])),
        45_000
    );
    // Max is guaranteed to be at least as large as default.
    assert_eq!(
        max_exec_timeout_ms_with(env_lookup(&[
            ("BASH_DEFAULT_TIMEOUT_MS", "900000"),
            ("BASH_MAX_TIMEOUT_MS", "300000"),
        ])),
        900_000
    );
    // Invalid or zero values fall back to defaults.
    assert_eq!(
        default_exec_timeout_ms_with(env_lookup(&[("BASH_DEFAULT_TIMEOUT_MS", "0")])),
        DEFAULT_EXEC_TIMEOUT_MS
    );
    assert_eq!(
        default_exec_timeout_ms_with(env_lookup(&[("BASH_DEFAULT_TIMEOUT_MS", "abc")])),
        DEFAULT_EXEC_TIMEOUT_MS
    );
}

#[test]
fn resolve_exec_yield_time_handles_tty_and_non_tty_and_windows_floor() {
    let no_env = env_lookup(&[]);
    assert_eq!(
        resolve_exec_yield_time_ms_with(
            None, /*tty*/ false, /*is_windows*/ false, &no_env
        ),
        DEFAULT_EXEC_TIMEOUT_MS
    );
    assert_eq!(
        resolve_exec_yield_time_ms_with(
            Some(500_000),
            /*tty*/ false,
            /*is_windows*/ false,
            &no_env
        ),
        500_000
    );
    assert_eq!(
        resolve_exec_yield_time_ms_with(
            Some(999_999),
            /*tty*/ false,
            /*is_windows*/ false,
            &no_env
        ),
        MAX_EXEC_TIMEOUT_MS
    );
    assert_eq!(
        resolve_exec_yield_time_ms_with(
            Some(100),
            /*tty*/ false,
            /*is_windows*/ true,
            &no_env
        ),
        WINDOWS_INITIAL_EXEC_YIELD_TIME_FLOOR_MS
    );
    assert_eq!(
        resolve_exec_yield_time_ms_with(
            None, /*tty*/ true, /*is_windows*/ false, &no_env
        ),
        DEFAULT_TTY_YIELD_TIME_MS
    );
    assert_eq!(
        resolve_exec_yield_time_ms_with(
            Some(90_000),
            /*tty*/ true,
            /*is_windows*/ false,
            &no_env
        ),
        MAX_YIELD_TIME_MS
    );
}

#[test]
fn resolve_write_stdin_yield_time_honors_explicit_and_config_ceiling() {
    assert_eq!(
        resolve_write_stdin_yield_time_ms(
            None,
            /*is_empty_poll*/ true,
            DEFAULT_MAX_BACKGROUND_TERMINAL_TIMEOUT_MS
        ),
        DEFAULT_EXEC_TIMEOUT_MS
    );
    assert_eq!(
        resolve_write_stdin_yield_time_ms(
            Some(250_000),
            /*is_empty_poll*/ true,
            DEFAULT_MAX_BACKGROUND_TERMINAL_TIMEOUT_MS
        ),
        250_000
    );
    // Respects higher configured ceiling (e.g. awaiter agent role).
    assert_eq!(
        resolve_write_stdin_yield_time_ms(Some(1_800_000), /*is_empty_poll*/ true, 3_600_000),
        1_800_000
    );
    // Non-empty write keeps tight interactive cap.
    assert_eq!(
        resolve_write_stdin_yield_time_ms(Some(90_000), /*is_empty_poll*/ false, 3_600_000),
        MAX_YIELD_TIME_MS
    );
}

#[test]
fn disable_background_tasks_env_parses_truthy_values() {
    assert!(!is_background_tasks_disabled_with(env_lookup(&[])));
    assert!(!is_background_tasks_disabled_with(env_lookup(&[(
        "CODEX_DISABLE_BACKGROUND_TASKS",
        "0"
    )])));
    assert!(is_background_tasks_disabled_with(env_lookup(&[(
        "CODEX_DISABLE_BACKGROUND_TASKS",
        "1"
    )])));
    assert!(is_background_tasks_disabled_with(env_lookup(&[(
        "CODEX_DISABLE_BACKGROUND_TASKS",
        "true"
    )])));
}

#[test]
fn format_timeout_duration_formats_clean_units() {
    assert_eq!(format_timeout_duration(Duration::from_millis(250)), "250ms");
    assert_eq!(format_timeout_duration(Duration::from_secs(10)), "10s");
    assert_eq!(format_timeout_duration(Duration::from_secs(60)), "1m");
    assert_eq!(format_timeout_duration(Duration::from_secs(120)), "2m");
}
