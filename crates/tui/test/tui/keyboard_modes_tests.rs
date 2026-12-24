use super::DisableModifyOtherKeys;
use super::EnableModifyOtherKeys;
use super::ResetKeyboardEnhancementFlags;
use super::keyboard_enhancement_disabled_for;
use super::keyboard_enhancement_flags;
use super::parse_bool_env;
use super::tmux_session_detected;
use super::tmux_should_enable_modify_other_keys_for;
use super::vscode_terminal_detected;
use codex_terminal_detection::TerminalName;
use crossterm::Command;
use crossterm::event::PushKeyboardEnhancementFlags;
use pretty_assertions::assert_eq;

fn ansi_for(command: impl Command) -> String {
    let mut out = String::new();
    command.write_ansi(&mut out).unwrap();
    out
}

#[test]
fn keyboard_enhancement_suppresses_release_reporting_for_iterm() {
    assert_eq!(
        ansi_for(PushKeyboardEnhancementFlags(keyboard_enhancement_flags(
            TerminalName::Iterm2,
            /*running_in_tmux_session*/ false,
            /*tmux_extended_keys_format*/ None
        ))),
        "\x1b[>5u"
    );
}

#[test]
fn keyboard_enhancement_suppresses_release_reporting_for_ghostty() {
    assert_eq!(
        ansi_for(PushKeyboardEnhancementFlags(keyboard_enhancement_flags(
            TerminalName::Ghostty,
            /*running_in_tmux_session*/ false,
            /*tmux_extended_keys_format*/ None
        ))),
        "\x1b[>5u"
    );
}

#[test]
fn keyboard_enhancement_preserves_repeat_reporting_for_kitty() {
    assert_eq!(
        ansi_for(PushKeyboardEnhancementFlags(keyboard_enhancement_flags(
            TerminalName::Kitty,
            /*running_in_tmux_session*/ false,
            /*tmux_extended_keys_format*/ None
        ))),
        "\x1b[>7u"
    );
}

#[test]
fn keyboard_enhancement_preserves_repeat_reporting_for_csi_u_tmux() {
    assert_eq!(
        ansi_for(PushKeyboardEnhancementFlags(keyboard_enhancement_flags(
            TerminalName::Kitty,
            /*running_in_tmux_session*/ true,
            Some("csi-u")
        ))),
        "\x1b[>7u"
    );
}

#[test]
fn keyboard_enhancement_preserves_shift_enter_for_xterm_tmux() {
    assert_eq!(
        ansi_for(PushKeyboardEnhancementFlags(keyboard_enhancement_flags(
            TerminalName::Kitty,
            /*running_in_tmux_session*/ true,
            Some("xterm")
        ))),
        "\x1b[>5u"
    );
}

#[test]
fn keyboard_enhancement_preserves_repeat_reporting_for_unknown_terminals() {
    assert_eq!(
        ansi_for(PushKeyboardEnhancementFlags(keyboard_enhancement_flags(
            TerminalName::Unknown,
            /*running_in_tmux_session*/ false,
            /*tmux_extended_keys_format*/ None
        ))),
        "\x1b[>7u"
    );
}

#[test]
fn keyboard_enhancement_uses_conservative_flags_when_tmux_format_is_unknown() {
    assert_eq!(
        ansi_for(PushKeyboardEnhancementFlags(keyboard_enhancement_flags(
            TerminalName::Unknown,
            /*running_in_tmux_session*/ true,
            /*tmux_extended_keys_format*/ None,
        ))),
        "\x1b[>5u"
    );
}

#[test]
fn keyboard_enhancement_env_flag_parses_common_values() {
    assert_eq!(parse_bool_env(Some("1")), Some(true));
    assert_eq!(parse_bool_env(Some("true")), Some(true));
    assert_eq!(parse_bool_env(Some("YES")), Some(true));
    assert_eq!(parse_bool_env(Some("0")), Some(false));
    assert_eq!(parse_bool_env(Some("false")), Some(false));
    assert_eq!(parse_bool_env(Some("NO")), Some(false));
    assert_eq!(parse_bool_env(Some("unexpected")), None);
    assert_eq!(parse_bool_env(/*value*/ None), None);
}

#[test]
fn keyboard_enhancement_auto_disables_for_vscode_in_wsl() {
    assert!(keyboard_enhancement_disabled_for(
        /*disable_env*/ None, /*is_wsl*/ true, /*is_vscode_terminal*/ true
    ));
}

#[test]
fn keyboard_enhancement_auto_disable_requires_wsl_and_vscode() {
    assert!(!keyboard_enhancement_disabled_for(
        /*disable_env*/ None, /*is_wsl*/ true, /*is_vscode_terminal*/ false
    ));
    assert!(!keyboard_enhancement_disabled_for(
        /*disable_env*/ None, /*is_wsl*/ false, /*is_vscode_terminal*/ true
    ));
}

#[test]
fn keyboard_enhancement_env_flag_overrides_auto_detection() {
    assert!(!keyboard_enhancement_disabled_for(
        Some("0"),
        /*is_wsl*/ true,
        /*is_vscode_terminal*/ true
    ));
    assert!(keyboard_enhancement_disabled_for(
        Some("1"),
        /*is_wsl*/ false,
        /*is_vscode_terminal*/ false
    ));
}

#[test]
fn vscode_terminal_detection_uses_linux_and_windows_term_program() {
    assert!(vscode_terminal_detected(
        Some("vscode"),
        /*windows_term_program*/ None
    ));
    assert!(vscode_terminal_detected(
        /*linux_term_program*/ None,
        Some("vscode")
    ));
    assert!(!vscode_terminal_detected(
        /*linux_term_program*/ None,
        Some("WindowsTerminal")
    ));
    assert!(!vscode_terminal_detected(
        /*linux_term_program*/ None, /*windows_term_program*/ None
    ));
}

#[test]
fn tmux_session_detection_accepts_tmux_or_tmux_pane() {
    assert!(tmux_session_detected(
        Some("/tmp/tmux-501/default,1,0"),
        /*tmux_pane*/ None
    ));
    assert!(tmux_session_detected(/*tmux*/ None, Some("%0")));
    assert!(!tmux_session_detected(
        /*tmux*/ None, /*tmux_pane*/ None
    ));
}

#[test]
fn tmux_modify_other_keys_only_requests_confirmed_csi_u_format() {
    assert!(tmux_should_enable_modify_other_keys_for(
        /*running_in_tmux_session*/ true,
        Some("csi-u")
    ));
    assert!(!tmux_should_enable_modify_other_keys_for(
        /*running_in_tmux_session*/ true, /*extended_keys_format*/ None
    ));
    assert!(!tmux_should_enable_modify_other_keys_for(
        /*running_in_tmux_session*/ true,
        Some("xterm")
    ));
    assert!(!tmux_should_enable_modify_other_keys_for(
        /*running_in_tmux_session*/ true,
        Some("")
    ));
    assert!(!tmux_should_enable_modify_other_keys_for(
        /*running_in_tmux_session*/ false,
        Some("csi-u")
    ));
}

#[test]
fn reset_keyboard_enhancement_flags_clears_all_pushed_levels() {
    assert_eq!(ansi_for(ResetKeyboardEnhancementFlags), "\x1b[<u");
}

#[test]
fn enable_modify_other_keys_requests_xterm_keyboard_reporting() {
    assert_eq!(ansi_for(EnableModifyOtherKeys), "\x1b[>4;2m");
}

#[test]
fn disable_modify_other_keys_resets_xterm_keyboard_reporting() {
    assert_eq!(ansi_for(DisableModifyOtherKeys), "\x1b[>4;0m");
}
