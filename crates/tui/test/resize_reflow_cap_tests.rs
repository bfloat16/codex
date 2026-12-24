use super::*;
use codex_terminal_detection::Multiplexer;

fn test_terminal(name: TerminalName) -> TerminalInfo {
    TerminalInfo {
        name,
        term_program: None,
        version: None,
        term: None,
        multiplexer: None,
    }
}

#[test]
fn auto_resize_reflow_max_rows_uses_terminal_defaults() {
    let cases = [
        (TerminalName::VsCode, VSCODE_RESIZE_REFLOW_MAX_ROWS),
        (
            TerminalName::WindowsTerminal,
            WINDOWS_TERMINAL_RESIZE_REFLOW_MAX_ROWS,
        ),
        (TerminalName::WezTerm, WEZTERM_RESIZE_REFLOW_MAX_ROWS),
        (TerminalName::Alacritty, ALACRITTY_RESIZE_REFLOW_MAX_ROWS),
        (
            TerminalName::Ghostty,
            DEFAULT_TERMINAL_RESIZE_REFLOW_FALLBACK_MAX_ROWS,
        ),
        (
            TerminalName::Unknown,
            DEFAULT_TERMINAL_RESIZE_REFLOW_FALLBACK_MAX_ROWS,
        ),
    ];

    for (terminal_name, expected_max_rows) in cases {
        assert_eq!(
            auto_resize_reflow_max_rows(terminal_name, /*running_in_vscode_terminal*/ false),
            expected_max_rows
        );
    }
}

#[test]
fn auto_resize_reflow_max_rows_prefers_vscode_probe() {
    assert_eq!(
        auto_resize_reflow_max_rows(
            TerminalName::WindowsTerminal,
            /*running_in_vscode_terminal*/ true
        ),
        VSCODE_RESIZE_REFLOW_MAX_ROWS
    );
}

#[test]
fn configured_resize_reflow_max_rows_overrides_auto_detection() {
    let terminal = test_terminal(TerminalName::VsCode);
    let config = TerminalResizeReflowConfig {
        max_rows: TerminalResizeReflowMaxRows::Limit(42),
    };

    assert_eq!(
        resize_reflow_max_rows_for(config, &terminal, /*running_in_vscode_terminal*/ false),
        Some(42)
    );
}

#[test]
fn disabled_resize_reflow_max_rows_keeps_all_rows() {
    let terminal = test_terminal(TerminalName::VsCode);
    let config = TerminalResizeReflowConfig {
        max_rows: TerminalResizeReflowMaxRows::Disabled,
    };

    assert_eq!(
        resize_reflow_max_rows_for(config, &terminal, /*running_in_vscode_terminal*/ false),
        None
    );
}

#[test]
fn unknown_terminal_uses_fallback_even_under_multiplexer() {
    let terminal = TerminalInfo {
        name: TerminalName::Unknown,
        term_program: None,
        version: None,
        term: Some("xterm-256color".to_string()),
        multiplexer: Some(Multiplexer::Tmux { version: None }),
    };
    let config = TerminalResizeReflowConfig::default();

    assert_eq!(
        resize_reflow_max_rows_for(config, &terminal, /*running_in_vscode_terminal*/ false),
        Some(DEFAULT_TERMINAL_RESIZE_REFLOW_FALLBACK_MAX_ROWS)
    );
}
