use super::argv_to_command_line;
use pretty_assertions::assert_eq;

#[test]
fn argv_to_command_line_quotes_each_argument_independently() {
    let argv = vec![
        "cmd.exe".to_string(),
        "/c".to_string(),
        "\"C:\\Program Files\\PowerShell\\7\\pwsh.exe\" -NoProfile -EncodedCommand abc=="
            .to_string(),
    ];

    assert_eq!(
        argv_to_command_line(&argv),
        "cmd.exe /c \"\\\"C:\\Program Files\\PowerShell\\7\\pwsh.exe\\\" -NoProfile -EncodedCommand abc==\""
    );
}

#[test]
fn argv_to_command_line_quotes_regular_program_args() {
    let argv = vec![
        "pwsh.exe".to_string(),
        "-Command".to_string(),
        "Write-Output \"hello world\"".to_string(),
    ];

    assert_eq!(
        argv_to_command_line(&argv),
        "pwsh.exe -Command \"Write-Output \\\"hello world\\\"\""
    );
}
