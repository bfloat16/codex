use super::UTF8_OUTPUT_PREFIX;
use super::extract_powershell_command;
#[cfg(windows)]
use super::parse_powershell_command_into_plain_commands;
use super::parse_powershell_script_into_plain_commands;
use super::prefix_powershell_script_with_utf8;

#[test]
fn extracts_basic_powershell_command() {
    let cmd = vec![
        "powershell".to_string(),
        "-Command".to_string(),
        "Write-Host hi".to_string(),
    ];
    let (_shell, script) = extract_powershell_command(&cmd).expect("extract");
    assert_eq!(script, "Write-Host hi");
}

#[test]
fn extracts_lowercase_flags() {
    let cmd = vec![
        "powershell".to_string(),
        "-nologo".to_string(),
        "-command".to_string(),
        "Write-Host hi".to_string(),
    ];
    let (_shell, script) = extract_powershell_command(&cmd).expect("extract");
    assert_eq!(script, "Write-Host hi");
}

#[test]
fn extracts_full_path_powershell_command() {
    let command = if cfg!(windows) {
        "C:\\windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe".to_string()
    } else {
        "/usr/local/bin/powershell.exe".to_string()
    };
    let cmd = vec![command, "-Command".to_string(), "Write-Host hi".to_string()];
    let (_shell, script) = extract_powershell_command(&cmd).expect("extract");
    assert_eq!(script, "Write-Host hi");
}

#[test]
fn extracts_with_noprofile_and_alias() {
    let cmd = vec![
        "pwsh".to_string(),
        "-NoProfile".to_string(),
        "-c".to_string(),
        "Get-ChildItem | Select-String foo".to_string(),
    ];
    let (_shell, script) = extract_powershell_command(&cmd).expect("extract");
    assert_eq!(script, "Get-ChildItem | Select-String foo");
}

#[test]
fn parses_powershell_command_chains_and_preserves_windows_paths() {
    assert_eq!(
        parse_powershell_script_into_plain_commands(r"echo safe && Remove-Item C:\important"),
        Some(vec![
            vec!["echo".to_string(), "safe".to_string()],
            vec!["Remove-Item".to_string(), r"C:\important".to_string()],
        ]),
    );
}

#[test]
fn prefixes_powershell_command_with_best_effort_utf8() {
    let cmd = vec![
        "powershell".to_string(),
        "-Command".to_string(),
        "Write-Host hi".to_string(),
    ];

    let prefixed = prefix_powershell_script_with_utf8(&cmd);

    assert_eq!(
        prefixed,
        vec![
            "powershell".to_string(),
            "-Command".to_string(),
            format!("{UTF8_OUTPUT_PREFIX}Write-Host hi"),
        ]
    );
}

#[test]
fn does_not_duplicate_utf8_prefix() {
    let cmd = vec![
        "powershell".to_string(),
        "-Command".to_string(),
        format!("{UTF8_OUTPUT_PREFIX}Write-Host hi"),
    ];

    assert_eq!(prefix_powershell_script_with_utf8(&cmd), cmd);
}

#[cfg(windows)]
#[test]
fn parses_plain_powershell_commands() {
    let commands = parse_powershell_command_into_plain_commands(&[
        "powershell.exe".to_string(),
        "-NoProfile".to_string(),
        "-Command".to_string(),
        "echo hi".to_string(),
    ])
    .expect("parse");

    assert_eq!(commands, vec![vec!["echo".to_string(), "hi".to_string()]]);
}

#[cfg(windows)]
#[test]
fn parses_multiple_plain_powershell_commands() {
    let commands = parse_powershell_command_into_plain_commands(&[
        "powershell.exe".to_string(),
        "-NoProfile".to_string(),
        "-Command".to_string(),
        "Write-Output foo | Measure-Object".to_string(),
    ])
    .expect("parse");

    assert_eq!(
        commands,
        vec![
            vec!["Write-Output".to_string(), "foo".to_string()],
            vec!["Measure-Object".to_string()],
        ]
    );
}
