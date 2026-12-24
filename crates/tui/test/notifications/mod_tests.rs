use super::detect_backend;
use super::supports_osc9;
use codex_config::types::NotificationMethod;
use codex_terminal_detection::TerminalInfo;
use codex_terminal_detection::TerminalName;
use pretty_assertions::assert_eq;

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
fn selects_osc9_method() {
    assert!(matches!(
        detect_backend(NotificationMethod::Osc9),
        super::DesktopNotificationBackend::Osc9(_)
    ));
}

#[test]
fn selects_bel_method() {
    assert!(matches!(
        detect_backend(NotificationMethod::Bel),
        super::DesktopNotificationBackend::Bel(_)
    ));
}

#[test]
fn supports_osc9_for_supported_terminals() {
    for name in [
        TerminalName::Ghostty,
        TerminalName::Iterm2,
        TerminalName::Kitty,
        TerminalName::WarpTerminal,
        TerminalName::WezTerm,
    ] {
        assert!(
            supports_osc9(&test_terminal(name)),
            "{name:?} should support OSC 9"
        );
    }
}

#[test]
fn supports_osc9_for_unsupported_terminals() {
    for name in [
        TerminalName::AppleTerminal,
        TerminalName::Alacritty,
        TerminalName::Dumb,
        TerminalName::GnomeTerminal,
        TerminalName::Konsole,
        TerminalName::Unknown,
        TerminalName::VsCode,
        TerminalName::Vte,
        TerminalName::WindowsTerminal,
    ] {
        assert_eq!(
            supports_osc9(&test_terminal(name)),
            false,
            "{name:?} should not support OSC 9"
        );
    }
}
