//! Detection of file-deletion operations across shell commands and `apply_patch`,
//! plus strict read-only profile helpers.
//!
//! File deletion is treated as a bypass-immune safety check across all
//! permission modes (Manual, Auto Approve, Bypass Permissions):
//! - In Read-Only mode, file deletion is forbidden outright.
//! - In all writable modes, file deletion must always prompt the human user
//!   directly (never auto-approved by `Never`, `default.rules`, session cache,
//!   or the Guardian auto-review model).

use base64::Engine;
use codex_apply_patch::ApplyPatchAction;
use codex_apply_patch::ApplyPatchFileChange;
use codex_protocol::models::PermissionProfile;
use codex_protocol::permissions::FileSystemSandboxKind;
use codex_protocol::permissions::FileSystemSandboxPolicy;
use codex_protocol::permissions::FileSystemSandboxPolicyContext;
use codex_shell_command::bash::parse_shell_lc_plain_commands;
use codex_shell_command::powershell::parse_powershell_command_into_plain_commands;

const MAX_SHELL_DEPTH: usize = 6;

/// Controls whether file-deletion commands and patches force human approval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeletionApprovalMode {
    /// Default: require explicit human approval for file deletions in writable modes.
    #[default]
    Enforce,
    /// Configured via `--dangerously-bypass-deletion-approval`: defer to the active
    /// approval policy instead of forcing a confirmation prompt (read-only mode still blocks).
    Bypass,
}

impl DeletionApprovalMode {
    pub fn from_bypass(bypass: bool) -> Self {
        if bypass { Self::Bypass } else { Self::Enforce }
    }
}

/// Reason surfaced to the user when a command is flagged as deleting files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDeletionMatch {
    pub reason: String,
}

/// Returns `true` when the active permission profile forbids all filesystem writes.
pub fn is_strict_read_only_policy(
    permission_profile: &PermissionProfile,
    file_system_sandbox_policy: &FileSystemSandboxPolicy,
    context: &FileSystemSandboxPolicyContext<'_>,
) -> bool {
    matches!(permission_profile, PermissionProfile::Managed { .. })
        && matches!(
            file_system_sandbox_policy.kind,
            FileSystemSandboxKind::Restricted
        )
        && !file_system_sandbox_policy.has_full_disk_write_access_with_context(context)
        && !file_system_sandbox_policy.has_configured_writable_roots(context)
}

/// Returns `true` when `permission_profile` is strictly read-only without needing
/// an explicit `FileSystemSandboxPolicyContext` (used in exec-policy evaluation).
pub fn is_strict_read_only_profile(permission_profile: &PermissionProfile) -> bool {
    let fs_policy = permission_profile.file_system_sandbox_policy();
    matches!(permission_profile, PermissionProfile::Managed { .. })
        && matches!(fs_policy.kind, FileSystemSandboxKind::Restricted)
        && !fs_policy.has_full_disk_write_access()
        && !fs_policy
            .entries
            .iter()
            .any(|entry| entry.access == codex_protocol::permissions::FileSystemAccessMode::Write)
}

/// Returns all paths deleted by an `apply_patch` action.
pub fn patch_deletes_files(action: &ApplyPatchAction) -> Vec<String> {
    let mut deleted: Vec<String> = action
        .changes()
        .iter()
        .filter_map(|(path, change)| match change {
            ApplyPatchFileChange::Delete { .. } => Some(path.to_path_buf().display().to_string()),
            ApplyPatchFileChange::Add { .. } | ApplyPatchFileChange::Update { .. } => None,
        })
        .collect();
    deleted.sort();
    deleted
}

/// Formats a concise user-facing warning message for an `apply_patch` that deletes files.
pub fn format_patch_deletion_reason(deleted_paths: &[String]) -> String {
    if deleted_paths.len() == 1 {
        format!(
            "File deletion requires explicit approval: deleting `{}`",
            deleted_paths[0]
        )
    } else {
        format!(
            "File deletion requires explicit approval: deleting {} files ({})",
            deleted_paths.len(),
            deleted_paths
                .iter()
                .take(3)
                .map(|p| format!("`{p}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Detects whether an argv command (including shell wrappers like `bash -lc`,
/// `sh -c`, `cmd.exe /c`, `pwsh -Command`, `powershell -Command`) performs file
/// or directory deletion.
pub fn detect_file_deletion(command: &[String]) -> Option<FileDeletionMatch> {
    detect_single_command_deletion_depth(command, /*depth*/ 0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScriptFlavor {
    Posix,
    PowerShell,
    CmdExe,
}

fn detect_single_command_deletion_depth(
    argv: &[String],
    depth: usize,
) -> Option<FileDeletionMatch> {
    let tokens = strip_command_wrappers(argv);
    let (raw_prog, args) = tokens.split_first()?;
    let prog = normalize_program_name(raw_prog);

    match prog.as_str() {
        "rm" | "rmdir" | "unlink" | "shred" | "srm" | "trash" | "trash-put" | "del" | "erase"
        | "rd" | "remove-item" | "ri" | "clear-recyclebin" => {
            return Some(FileDeletionMatch {
                reason: format!("File deletion requires explicit approval (`{raw_prog}`)."),
            });
        }
        "gio" => {
            if args
                .first()
                .is_some_and(|arg| arg.eq_ignore_ascii_case("trash"))
            {
                return Some(FileDeletionMatch {
                    reason: "File deletion requires explicit approval (`gio trash`).".to_string(),
                });
            }
        }
        "git" => {
            return detect_git_deletion(args);
        }
        "find" => {
            return detect_find_deletion(args, depth);
        }
        "xargs" => {
            return detect_xargs_deletion(args, depth);
        }
        "python" | "python3" | "py" => {
            return detect_inline_script_deletion(
                args,
                "-c",
                &[
                    "os.remove",
                    "os.unlink",
                    "os.rmdir",
                    "os.removedirs",
                    "shutil.rmtree",
                    ".unlink(",
                ],
            );
        }
        "node" | "nodejs" => {
            for flag in ["-e", "--eval"] {
                if let Some(found) = detect_inline_script_deletion(
                    args,
                    flag,
                    &[
                        "unlinkSync",
                        "unlink(",
                        "rmSync",
                        "rmdirSync",
                        "rmdir(",
                        "fs.rm(",
                        "promises.rm(",
                    ],
                ) {
                    return Some(found);
                }
            }
        }
        "perl" => {
            return detect_inline_script_deletion(args, "-e", &["unlink", "rmtree"]);
        }
        "ruby" => {
            return detect_inline_script_deletion(
                args,
                "-e",
                &[
                    "File.delete",
                    "File.unlink",
                    "FileUtils.rm",
                    "Dir.delete",
                    "Dir.unlink",
                    "Dir.rmdir",
                ],
            );
        }
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" if depth < MAX_SHELL_DEPTH => {
            if let Some(parsed) = parse_shell_lc_plain_commands(tokens) {
                for subcmd in &parsed {
                    if let Some(found) = detect_single_command_deletion_depth(subcmd, depth + 1) {
                        return Some(found);
                    }
                }
            }
            if let Some(script) = extract_posix_shell_script(tokens)
                && let Some(found) =
                    detect_script_deletion_depth(&script, ScriptFlavor::Posix, depth + 1)
            {
                return Some(found);
            }
        }
        "pwsh" | "powershell" if depth < MAX_SHELL_DEPTH => {
            if let Some(ps_commands) = parse_powershell_command_into_plain_commands(tokens) {
                for subcmd in &ps_commands {
                    if let Some(found) = detect_single_command_deletion_depth(subcmd, depth + 1) {
                        return Some(found);
                    }
                }
            }
            if let Some(script) = extract_powershell_script(tokens)
                && let Some(found) =
                    detect_script_deletion_depth(&script, ScriptFlavor::PowerShell, depth + 1)
            {
                return Some(found);
            }
        }
        "cmd" if depth < MAX_SHELL_DEPTH => {
            if let Some(script) = extract_cmd_exe_script(tokens)
                && let Some(found) =
                    detect_script_deletion_depth(&script, ScriptFlavor::CmdExe, depth + 1)
            {
                return Some(found);
            }
        }
        _ => {}
    }

    None
}

fn detect_git_deletion(args: &[String]) -> Option<FileDeletionMatch> {
    // Skip global git flags like `-C <path>`, `--git-dir=<path>`, `-c k=v`.
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-C" | "-c" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    let subcmd = args.get(i)?.as_str();
    let rest = &args[i + 1..];

    let mut is_dry_run = false;
    let mut has_force = false;
    let mut idx = 0;
    while idx < rest.len() {
        let arg = rest[idx].as_str();
        if arg == "--" {
            break;
        }
        // Skip option value for `-e <pattern>` / `--exclude <pattern>`.
        if arg == "-e" || arg == "--exclude" {
            idx += 2;
            continue;
        }
        if arg.starts_with("-e") || arg.starts_with("--exclude=") {
            idx += 1;
            continue;
        }
        if arg == "-n" || arg == "--dry-run" {
            is_dry_run = true;
        } else if arg == "--force" {
            has_force = true;
        } else if arg.starts_with('-') && !arg.starts_with("--") {
            let short = &arg[1..];
            if short.contains('n') {
                is_dry_run = true;
            }
            if short.contains('f') {
                has_force = true;
            }
        }
        idx += 1;
    }

    if is_dry_run {
        return None;
    }
    if subcmd == "rm" {
        return Some(FileDeletionMatch {
            reason: "File deletion requires explicit approval (`git rm`).".to_string(),
        });
    }
    if subcmd == "clean" && has_force {
        return Some(FileDeletionMatch {
            reason: "File deletion requires explicit approval (`git clean -f`).".to_string(),
        });
    }
    None
}

fn detect_find_deletion(args: &[String], depth: usize) -> Option<FileDeletionMatch> {
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].as_str();
        if arg == "-delete" {
            return Some(FileDeletionMatch {
                reason: "File deletion requires explicit approval (`find -delete`).".to_string(),
            });
        }
        if matches!(arg, "-exec" | "-execdir" | "-ok" | "-okdir") {
            let start = idx + 1;
            let mut end = start;
            while end < args.len() {
                let tok = args[end].as_str();
                if tok == ";" || tok == "\\;" || tok == "+" {
                    break;
                }
                end += 1;
            }
            let sub_argv = &args[start..end];
            if !sub_argv.is_empty() {
                if let Some(exec_prog) = sub_argv.first()
                    && is_direct_deletion_program(&normalize_program_name(exec_prog))
                {
                    return Some(FileDeletionMatch {
                        reason: format!(
                            "File deletion requires explicit approval (`find {arg} {exec_prog}`)."
                        ),
                    });
                }
                if depth < MAX_SHELL_DEPTH
                    && let Some(found) = detect_single_command_deletion_depth(sub_argv, depth + 1)
                {
                    return Some(found);
                }
            }
            idx = end + 1;
            continue;
        }
        idx += 1;
    }
    None
}

fn detect_xargs_deletion(args: &[String], depth: usize) -> Option<FileDeletionMatch> {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            i += 1;
            break;
        }
        if matches!(
            arg,
            "-I" | "-L" | "-n" | "-P" | "-d" | "-E" | "-s" | "-a" | "--replace"
        ) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }
    if i < args.len() && depth < MAX_SHELL_DEPTH {
        return detect_single_command_deletion_depth(&args[i..], depth + 1);
    }
    None
}

fn detect_inline_script_deletion(
    args: &[String],
    flag: &str,
    needles: &[&str],
) -> Option<FileDeletionMatch> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let code = if arg == flag {
            iter.next().map(String::as_str)
        } else if flag.starts_with("--") {
            arg.strip_prefix(flag)
                .and_then(|rest| rest.strip_prefix('='))
        } else {
            arg.strip_prefix(flag).filter(|rest| !rest.is_empty())
        };
        if let Some(code) = code {
            for needle in needles {
                if code.contains(needle) {
                    return Some(FileDeletionMatch {
                        reason: format!(
                            "File deletion requires explicit approval (inline script uses `{needle}`)."
                        ),
                    });
                }
            }
        }
    }
    None
}

fn detect_script_deletion_depth(
    script: &str,
    flavor: ScriptFlavor,
    depth: usize,
) -> Option<FileDeletionMatch> {
    if flavor == ScriptFlavor::PowerShell {
        let lower = script.to_ascii_lowercase();
        for dot_net_delete in ["::delete(", "clear-recyclebin"] {
            if lower.contains(dot_net_delete) {
                return Some(FileDeletionMatch {
                    reason: format!(
                        "File deletion requires explicit approval (PowerShell `{dot_net_delete}`)."
                    ),
                });
            }
        }
    }

    if depth < MAX_SHELL_DEPTH {
        for nested in extract_command_substitutions(script, flavor) {
            if let Some(found) = detect_script_deletion_depth(&nested, flavor, depth + 1) {
                return Some(found);
            }
        }
    }

    for segment in split_script_segments(script, flavor) {
        let tokens = tokenize_segment(segment, flavor);
        if tokens.is_empty() {
            continue;
        }
        // Handle simple loop/conditional keywords (`do rm ...`, `then rm ...`, `else rm ...`).
        let mut slice = tokens.as_slice();
        while let Some(first) = slice.first() {
            let lower = first.to_ascii_lowercase();
            if matches!(lower.as_str(), "do" | "then" | "else" | "!" | "if" | "elif") {
                slice = &slice[1..];
            } else {
                break;
            }
        }
        if let Some(found) = detect_single_command_deletion_depth(slice, depth) {
            return Some(found);
        }
    }
    None
}

fn strip_command_wrappers(argv: &[String]) -> &[String] {
    let mut slice = argv;
    loop {
        let Some(first) = slice.first() else {
            return slice;
        };
        // Skip leading POSIX `KEY=VAL` environment assignments.
        if first.contains('=') && !first.starts_with('=') && !first.starts_with('-') {
            slice = &slice[1..];
            continue;
        }
        let prog = normalize_program_name(first);
        match prog.as_str() {
            "command" | "nohup" | "time" | "exec" | "builtin" => {
                slice = skip_leading_flags(&slice[1..]);
            }
            "env" | "sudo" => {
                let mut rest = &slice[1..];
                while let Some(tok) = rest.first() {
                    if tok == "--" {
                        rest = &rest[1..];
                        break;
                    }
                    if tok.starts_with('-') {
                        // Flags like `env -u VAR` or `sudo -u root` take a value.
                        if matches!(tok.as_str(), "-u" | "-C" | "-g" | "-h" | "-p") {
                            rest = rest.get(2..).unwrap_or(&[]);
                        } else {
                            rest = &rest[1..];
                        }
                    } else if tok.contains('=') && !tok.starts_with('=') {
                        rest = &rest[1..];
                    } else {
                        break;
                    }
                }
                slice = rest;
            }
            "timeout" | "nice" => {
                let mut rest = skip_leading_flags(&slice[1..]);
                if prog == "timeout" && !rest.is_empty() {
                    // Skip the duration argument of `timeout <duration> <cmd>`.
                    rest = &rest[1..];
                }
                slice = rest;
            }
            _ => return slice,
        }
    }
}

fn skip_leading_flags(mut slice: &[String]) -> &[String] {
    while let Some(tok) = slice.first() {
        if tok == "--" {
            return &slice[1..];
        }
        if tok.starts_with('-') {
            slice = &slice[1..];
        } else {
            break;
        }
    }
    slice
}

fn is_direct_deletion_program(prog: &str) -> bool {
    matches!(
        prog,
        "rm" | "rmdir"
            | "unlink"
            | "shred"
            | "srm"
            | "trash"
            | "trash-put"
            | "del"
            | "erase"
            | "rd"
            | "remove-item"
            | "ri"
    )
}

fn normalize_program_name(raw: &str) -> String {
    let trimmed = raw.trim_matches(|c| c == '\'' || c == '"' || c == '&');
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let lower = name.to_ascii_lowercase();
    lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".cmd"))
        .or_else(|| lower.strip_suffix(".bat"))
        .unwrap_or(&lower)
        .to_string()
}

fn extract_posix_shell_script(command: &[String]) -> Option<String> {
    let prog = normalize_program_name(command.first()?);
    if !matches!(
        prog.as_str(),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish"
    ) {
        return None;
    }
    for (idx, arg) in command.iter().enumerate().skip(1) {
        if arg == "--" {
            break;
        }
        let is_c_flag = arg == "--command"
            || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('c'));
        if is_c_flag {
            return command.get(idx + 1).cloned();
        }
    }
    None
}

fn extract_powershell_script(command: &[String]) -> Option<String> {
    let prog = normalize_program_name(command.first()?);
    if !matches!(prog.as_str(), "pwsh" | "powershell") {
        return None;
    }
    for (idx, arg) in command.iter().enumerate().skip(1) {
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "-c" | "-command" | "/c" | "/command") {
            let rest = command.get(idx + 1..)?;
            if rest.is_empty() {
                return None;
            }
            return Some(rest.join(" "));
        }
        if matches!(
            lower.as_str(),
            "-e" | "-ec" | "-enc" | "-encodedcommand" | "/e" | "/ec" | "/enc" | "/encodedcommand"
        ) && let Some(encoded) = command.get(idx + 1)
            && let Some(decoded) = decode_powershell_encoded_command(encoded)
        {
            return Some(decoded);
        }
    }
    None
}

fn decode_powershell_encoded_command(encoded: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

fn extract_cmd_exe_script(command: &[String]) -> Option<String> {
    let prog = normalize_program_name(command.first()?);
    if prog != "cmd" {
        return None;
    }
    for (idx, arg) in command.iter().enumerate().skip(1) {
        if arg.eq_ignore_ascii_case("/c") || arg.eq_ignore_ascii_case("/k") {
            let rest = command.get(idx + 1..)?;
            if rest.is_empty() {
                return None;
            }
            return Some(rest.join(" "));
        }
        let lower = arg.to_ascii_lowercase();
        if lower.starts_with("/c") || lower.starts_with("/k") {
            let inline = &arg[2..];
            let mut parts = Vec::new();
            if !inline.is_empty() {
                parts.push(inline.to_string());
            }
            if let Some(rest) = command.get(idx + 1..) {
                parts.extend(rest.iter().cloned());
            }
            if !parts.is_empty() {
                return Some(parts.join(" "));
            }
        }
    }
    None
}

/// Extracts nested `$(...)` and `` `...` `` command substitutions (including inside
/// double quotes, while ignoring single-quoted literals).
fn extract_command_substitutions(script: &str, flavor: ScriptFlavor) -> Vec<String> {
    if flavor == ScriptFlavor::CmdExe {
        return Vec::new();
    }
    let bytes = script.as_bytes();
    let mut results = Vec::new();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < bytes.len() {
        let b = bytes[i];
        if flavor == ScriptFlavor::Posix && b == b'\\' && !in_single {
            i += 2;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && b == b'$' && bytes.get(i + 1) == Some(&b'(') {
            let start = i + 2;
            let mut depth = 1usize;
            let mut j = start;
            let mut sub_single = false;
            let mut sub_double = false;
            while j < bytes.len() && depth > 0 {
                let c = bytes[j];
                if flavor == ScriptFlavor::Posix && c == b'\\' && !sub_single {
                    j += 2;
                    continue;
                }
                if c == b'\'' && !sub_double {
                    sub_single = !sub_single;
                } else if c == b'"' && !sub_single {
                    sub_double = !sub_double;
                } else if !sub_single && !sub_double {
                    if c == b'(' {
                        depth += 1;
                    } else if c == b')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
                j += 1;
            }
            if depth == 0 && j > start {
                results.push(script[start..j].to_string());
                i = j + 1;
                continue;
            }
        }
        if !in_single && flavor == ScriptFlavor::Posix && b == b'`' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'`' {
                    break;
                }
                j += 1;
            }
            if j < bytes.len() && j > start {
                results.push(script[start..j].to_string());
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }

    results
}

/// Splits a shell script into command segments on unquoted `;`, `&`, `|`, `\n`, `(`, `)`.
fn split_script_segments(script: &str, flavor: ScriptFlavor) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut start = 0usize;

    for (idx, ch) in script.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if flavor == ScriptFlavor::Posix && ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && matches!(ch, ';' | '&' | '|' | '\n' | '\r' | '(' | ')') {
            let seg = script[start..idx].trim();
            if !seg.is_empty() {
                segments.push(seg);
            }
            start = idx + ch.len_utf8();
        }
    }
    let tail = script[start..].trim();
    if !tail.is_empty() {
        segments.push(tail);
    }
    segments
}

/// Lightweight quote-aware tokenizer for a single command segment.
fn tokenize_segment(segment: &str, flavor: ScriptFlavor) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = segment.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' && !in_single {
            match flavor {
                ScriptFlavor::Posix => {
                    if let Some(&next) = chars.peek()
                        && matches!(next, '"' | '\'' | '\\' | ' ' | '\t')
                    {
                        current.push(next);
                        chars.next();
                        continue;
                    }
                    // Preserve unescaped backslashes (e.g. Windows paths or `\;`).
                    current.push('\\');
                    continue;
                }
                ScriptFlavor::CmdExe | ScriptFlavor::PowerShell => {
                    if chars.peek() == Some(&'"') {
                        current.push('"');
                        chars.next();
                    } else {
                        // Preserve Windows path separators (`C:\msys64\usr\bin\rm.exe`)
                        // and PowerShell module qualifiers (`Microsoft.PowerShell.Management\Remove-Item`).
                        current.push('\\');
                    }
                    continue;
                }
            }
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
#[path = "../test/file_deletion_tests.rs"]
mod tests;
