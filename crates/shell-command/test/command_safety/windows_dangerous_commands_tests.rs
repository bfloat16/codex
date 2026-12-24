use super::is_dangerous_command_windows;

fn vec_str(items: &[&str]) -> Vec<String> {
    items.iter().map(std::string::ToString::to_string).collect()
}

#[test]
fn powershell_start_process_url_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-NoLogo",
        "-Command",
        "Start-Process 'https://example.com'"
    ])));
}

#[test]
fn powershell_start_process_url_with_trailing_semicolon_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Start-Process('https://example.com');"
    ])));
}

#[test]
fn powershell_start_process_mixed_case_urls_are_dangerous() {
    for script in [
        "Start-Process('HTTP://example.com');",
        "Start-Process('hTtPs://example.com');",
    ] {
        assert!(
            is_dangerous_command_windows(&vec_str(&["powershell", "-Command", script])),
            "{script}"
        );
    }
}

#[test]
fn powershell_start_process_local_is_not_flagged() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Start-Process notepad.exe"
    ])));
}

#[test]
fn cmd_start_with_url_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "start",
        "https://example.com"
    ])));
}

#[test]
fn msedge_with_url_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "msedge.exe",
        "https://example.com"
    ])));
}

#[test]
fn explorer_with_directory_is_not_flagged() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "explorer.exe",
        "."
    ])));
}

// Force delete tests for PowerShell

#[test]
fn powershell_remove_item_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Remove-Item test -Force"
    ])));
}

#[test]
fn powershell_remove_item_recurse_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Remove-Item test -Recurse -Force"
    ])));
}

#[test]
fn powershell_ri_alias_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "pwsh",
        "-Command",
        "ri test -Force"
    ])));
}

#[test]
fn powershell_remove_item_without_force_is_not_flagged() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Remove-Item test"
    ])));
}

// Force delete tests for CMD
#[test]
fn cmd_del_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "del", "/f", "test.txt"
    ])));
}

#[test]
fn cmd_erase_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "erase", "/f", "test.txt"
    ])));
}

#[test]
fn cmd_del_without_force_is_not_flagged() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "del", "test.txt"
    ])));
}

#[test]
fn cmd_rd_recursive_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "rd", "/s", "/q", "test"
    ])));
}

#[test]
fn cmd_rd_without_quiet_is_not_flagged() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "rd", "/s", "test"
    ])));
}

#[test]
fn cmd_rmdir_recursive_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "rmdir", "/s", "/q", "test"
    ])));
}

// Test exact scenario from issue #8567
#[test]
fn powershell_remove_item_path_recurse_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Remove-Item -Path 'test' -Recurse -Force"
    ])));
}

#[test]
fn powershell_remove_item_force_with_semicolon_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Remove-Item test -Force; Write-Host done"
    ])));
}

#[test]
fn powershell_remove_item_force_inside_block_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "if ($true) { Remove-Item test -Force}"
    ])));
}

#[test]
fn powershell_remove_item_force_inside_brackets_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "[void]( Remove-Item test -Force)]"
    ])));
}

#[test]
fn cmd_del_path_containing_f_is_not_flagged() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "del",
        "C:/foo/bar.txt"
    ])));
}

#[test]
fn cmd_rd_path_containing_s_is_not_flagged() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "rd",
        "C:/source"
    ])));
}

#[test]
fn cmd_bypass_chained_del_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "echo", "hello", "&", "del", "/f", "file.txt"
    ])));
}

#[test]
fn powershell_chained_no_space_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Write-Host hi;Remove-Item -Force C:\\tmp"
    ])));
}

#[test]
fn powershell_comma_separated_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "del,-Force,C:\\foo"
    ])));
}

#[test]
fn cmd_echo_del_is_not_dangerous() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "echo", "del", "/f"
    ])));
}

#[test]
fn cmd_del_single_string_argument_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "del /f file.txt"
    ])));
}

#[test]
fn cmd_del_chained_single_string_argument_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "echo hello & del /f file.txt"
    ])));
}

#[test]
fn cmd_chained_no_space_del_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "echo hi&del /f file.txt"
    ])));
}

#[test]
fn cmd_chained_andand_no_space_del_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "echo hi&&del /f file.txt"
    ])));
}

#[test]
fn cmd_chained_oror_no_space_del_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "echo hi||del /f file.txt"
    ])));
}

#[test]
fn cmd_start_url_single_string_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "start https://example.com"
    ])));
}

#[test]
fn cmd_chained_no_space_rmdir_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        "echo hi&rmdir /s /q testdir"
    ])));
}

#[test]
fn cmd_del_force_uppercase_flag_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd", "/c", "DEL", "/F", "file.txt"
    ])));
}

#[test]
fn cmdexe_r_del_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd.exe", "/r", "del", "/f", "file.txt"
    ])));
}

#[test]
fn cmd_start_quoted_url_single_string_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        r#"start "https://example.com""#
    ])));
}

#[test]
fn cmd_start_title_then_url_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "cmd",
        "/c",
        r#"start "" https://example.com"#
    ])));
}

#[test]
fn powershell_rm_alias_force_is_dangerous() {
    assert!(is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "rm test -Force"
    ])));
}

#[test]
fn powershell_benign_force_separate_command_is_not_dangerous() {
    assert!(!is_dangerous_command_windows(&vec_str(&[
        "powershell",
        "-Command",
        "Get-ChildItem -Force; Remove-Item test"
    ])));
}
