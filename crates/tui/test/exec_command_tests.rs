use super::*;

#[test]
fn test_escape_command() {
    let args = vec!["foo".into(), "bar baz".into(), "weird&stuff".into()];
    let cmdline = escape_command(&args);
    assert_eq!(cmdline, "foo 'bar baz' 'weird&stuff'");
}

#[test]
fn test_strip_bash_lc_and_escape() {
    // Test bash
    let args = vec!["bash".into(), "-lc".into(), "echo hello".into()];
    let cmdline = strip_bash_lc_and_escape(&args);
    assert_eq!(cmdline, "echo hello");

    // Test zsh
    let args = vec!["zsh".into(), "-lc".into(), "echo hello".into()];
    let cmdline = strip_bash_lc_and_escape(&args);
    assert_eq!(cmdline, "echo hello");

    // Test absolute path to zsh
    let args = vec!["/usr/bin/zsh".into(), "-lc".into(), "echo hello".into()];
    let cmdline = strip_bash_lc_and_escape(&args);
    assert_eq!(cmdline, "echo hello");

    // Test absolute path to bash
    let args = vec!["/bin/bash".into(), "-lc".into(), "echo hello".into()];
    let cmdline = strip_bash_lc_and_escape(&args);
    assert_eq!(cmdline, "echo hello");
}

#[test]
fn split_command_string_round_trips_shell_wrappers() {
    let command = shlex::try_join(["/bin/zsh", "-lc", r#"python3 -c 'print("Hello, world!")'"#])
        .expect("round-trippable command");
    assert_eq!(
        split_command_string(&command),
        vec![
            "/bin/zsh".to_string(),
            "-lc".to_string(),
            r#"python3 -c 'print("Hello, world!")'"#.to_string(),
        ]
    );
}

#[test]
fn split_command_string_preserves_non_roundtrippable_windows_commands() {
    let command = r#"C:\Program Files\Git\bin\bash.exe -lc "echo hi""#;
    assert_eq!(split_command_string(command), vec![command.to_string()]);
}
