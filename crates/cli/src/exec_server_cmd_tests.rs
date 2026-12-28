use std::path::PathBuf;

use clap::Parser;
use pretty_assertions::assert_eq;

use super::ExecServerCli;

#[test]
fn parses_stdio_listen_and_cwd_flags() {
    let cli = ExecServerCli::try_parse_from([
        "exec-server",
        "--listen",
        "stdio",
        "--cwd",
        "/workspace/project",
        "--concurrent-requests",
        "4",
    ])
    .expect("exec-server CLI flags should parse");

    assert_eq!(cli.listen, "stdio");
    assert_eq!(cli.cwd, Some(PathBuf::from("/workspace/project")));
    assert!(cli.concurrent_requests.is_some());
}
