use super::*;
use pretty_assertions::assert_eq;

fn candidates() -> impl Iterator<Item = Shell> {
    ["bash.exe", "pwsh.exe", "powershell.exe", "cmd.exe"]
        .into_iter()
        .map(|name| Shell {
            shell_type: codex_shell_command::shell_detect::detect_shell_type(name).expect("shell"),
            shell_path: name.into(),
        })
}

#[test]
fn selects_first_working_executable_and_preserves_version() -> anyhow::Result<()> {
    for (expected, output, version) in [
        ("bash.exe", "codex-shell-ok", None),
        ("pwsh.exe", "7.6.1\r\n", Some((7, 6))),
        ("powershell.exe", "5.1.26100.1\r\n", Some((5, 1))),
        ("cmd.exe", "codex-shell-ok\r\n", None),
    ] {
        let mut attempted = Vec::new();
        let verified = select_shell(candidates(), |command| {
            attempted.push(command[0].clone());
            if command[0] == expected {
                return Ok(CaptureResult {
                    stdout: output.as_bytes().to_vec(),
                    ..Default::default()
                });
            }
            match command[0].as_str() {
                "bash.exe" => Ok(CaptureResult {
                    exit_code: 256,
                    ..Default::default()
                }),
                "pwsh.exe" => anyhow::bail!("Access denied"),
                _ => Ok(CaptureResult {
                    timed_out: true,
                    stdout: b"5.1".to_vec(),
                    ..Default::default()
                }),
            }
        })?;
        assert_eq!(
            attempted,
            ["bash.exe", "pwsh.exe", "powershell.exe", "cmd.exe"]
                .into_iter()
                .take_while(|name| *name != expected)
                .chain([expected])
                .collect::<Vec<_>>()
        );
        assert_eq!(
            (verified.shell.shell_path, verified.version),
            (expected.into(), version)
        );
    }
    Ok(())
}

#[test]
fn zero_exit_without_expected_shell_output_fails() {
    assert!(select_shell(candidates(), |_| Ok(CaptureResult::default())).is_err());
}
