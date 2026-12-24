use crossterm::Command;
use pretty_assertions::assert_eq;

use super::PostNotification;

#[test]
fn post_notification_writes_plain_osc9_sequence() {
    let mut ansi = String::new();
    let command = PostNotification {
        message: "hello".to_string(),
        dcs_passthrough: false,
    };

    command
        .write_ansi(&mut ansi)
        .expect("OSC 9 command should format");

    assert_eq!(ansi, "\u{1b}]9;hello\u{7}");
}

#[test]
fn post_notification_writes_tmux_dcs_wrapped_osc9_sequence() {
    let mut ansi = String::new();
    let command = PostNotification {
        message: "done".to_string(),
        dcs_passthrough: true,
    };

    command
        .write_ansi(&mut ansi)
        .expect("OSC 9 command should format");

    assert_eq!(ansi, "\u{1b}Ptmux;\u{1b}\u{1b}]9;done\u{7}\u{1b}\\");
}

#[test]
fn post_notification_escapes_escape_bytes_inside_tmux_payload() {
    let mut ansi = String::new();
    let command = PostNotification {
        message: "danger\u{1b}[31m".to_string(),
        dcs_passthrough: true,
    };

    command
        .write_ansi(&mut ansi)
        .expect("OSC 9 command should format");

    assert_eq!(
        ansi,
        "\u{1b}Ptmux;\u{1b}\u{1b}]9;danger\u{1b}\u{1b}[31m\u{7}\u{1b}\\"
    );
}
