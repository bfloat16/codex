use clap::error::ErrorKind;
use pretty_assertions::assert_eq;

use super::*;

fn exec_server_from_args(args: &[&str]) -> ExecServerCommand {
    let cli = MultitoolCli::try_parse_from(
        ["codex", "exec-server"]
            .into_iter()
            .chain(args.iter().copied()),
    )
    .expect("parse executor arguments");
    let Some(Subcommand::ExecServer(command)) = cli.subcommand else {
        panic!("expected executor command");
    };
    command
}

#[test]
fn exec_server_help_documents_remote_options() {
    let command = MultitoolCli::command()
        .term_width(80)
        .mut_subcommand("exec-server", |command| {
            command.mut_arg("exit_on_stdin_close", |arg| arg.hide_env_values(true))
        });
    let help = command
        .try_get_matches_from(["codex", "exec-server", "--help"])
        .expect_err("help should exit before running the executor");
    assert_eq!(help.kind(), ErrorKind::DisplayHelp);
    let help_text = help
        .to_string()
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!(help_text);
}

#[test]
fn exec_server_defaults_preserve_local_and_noise_modes() {
    for args in [
        vec![],
        vec!["--listen", "stdio"],
        vec![
            "--remote",
            "https://registry.example.com",
            "--environment-id",
            "env-1",
        ],
        vec![
            "--remote",
            "https://registry.example.com",
            "--environment-id",
            "env-1",
            "--remote-transport",
            "noise",
        ],
    ] {
        let command = exec_server_from_args(&args);
        assert_eq!(command.remote_transport, ExecServerRemoteTransport::Noise);
        command
            .validate_remote_transport()
            .expect("valid existing mode");
    }
}

#[test]
fn exec_server_rejects_invalid_remote_transport() {
    let error = MultitoolCli::try_parse_from([
        "codex",
        "exec-server",
        "--remote",
        "https://registry.example.com",
        "--environment-id",
        "env-1",
        "--remote-transport",
        "unsupported",
    ])
    .expect_err("reject invalid remote arguments");
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
}

#[test]
fn exec_server_transport_options_require_registration_arguments() {
    for options in [
        vec!["--remote-transport", "noise"],
        vec!["--remote-transport", "direct"],
        vec![
            "--remote",
            "https://registry.example.com",
            "--remote-transport",
            "direct",
        ],
    ] {
        let error =
            MultitoolCli::try_parse_from(["codex", "exec-server"].into_iter().chain(options))
                .expect_err("require remote URL and environment ID");
        assert_eq!(error.kind(), ErrorKind::MissingRequiredArgument);
    }
}

#[tokio::test]
async fn exec_server_direct_forwarding_remains_rejected() {
    let command = exec_server_from_args(&[
        "forward",
        "--connect",
        "ws://127.0.0.1:8765",
        "--remote",
        "https://registry.example.com",
        "--environment-id",
        "env-1",
        "--remote-transport",
        "direct",
    ]);
    assert_eq!(command.remote_transport, ExecServerRemoteTransport::Direct);
    let error = run_exec_server_command(
        command,
        &Arg0DispatchPaths::default(),
        &CliConfigOverrides::default(),
        /*strict_config*/ false,
    )
    .await
    .expect_err("Direct forwarding is unsupported before startup");
    assert_eq!(
        error.to_string(),
        "direct exec-server transport does not support forwarding"
    );
}
