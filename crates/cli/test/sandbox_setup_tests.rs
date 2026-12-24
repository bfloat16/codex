use super::*;

#[test]
fn parses_managed_user_identity() {
    let command = SandboxSetupCommand::try_parse_from([
        "setup",
        "--elevated",
        "--user",
        "DOMAIN\\alice",
        "--codex-home",
        r"C:\Users\alice\.codex",
    ])
    .expect("parse");

    assert!(command.elevated_sandbox_level);
    assert_eq!(command.user.as_deref(), Some(r"DOMAIN\alice"));
    assert!(!command.current_user);
    assert_eq!(
        command.codex_home.as_deref(),
        Some(std::path::Path::new(r"C:\Users\alice\.codex"))
    );
}

#[test]
fn requires_explicit_user_identity() {
    let err = SandboxSetupCommand::try_parse_from(["setup", "--elevated"])
        .expect_err("parse should fail");

    assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
}

#[test]
fn requires_codex_home_for_managed_user() {
    let err =
        SandboxSetupCommand::try_parse_from(["setup", "--elevated", "--user", "DOMAIN\\alice"])
            .expect_err("parse should fail");

    assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);
}

#[test]
fn parses_setup_from_sandbox_command_args() {
    let command = parse_setup_command(&[
        "setup".to_string(),
        "--elevated".to_string(),
        "--user".to_string(),
        r"DOMAIN\alice".to_string(),
        "--codex-home".to_string(),
        r"C:\Users\alice\.codex".to_string(),
    ])
    .expect("parse")
    .expect("setup command");

    assert_eq!(command.user.as_deref(), Some(r"DOMAIN\alice"));
}

#[test]
fn ignores_non_setup_sandbox_command_args() {
    let command = parse_setup_command(&["echo".to_string(), "hello".to_string()]).expect("parse");

    assert!(command.is_none());
}
