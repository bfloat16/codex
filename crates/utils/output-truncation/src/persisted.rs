//! Claude Code-aligned formatting and budget helpers for persisted large tool outputs.

/// Opening XML tag wrapping persisted tool output notices.
pub const PERSISTED_OUTPUT_TAG: &str = "<persisted-output>";

/// Closing XML tag wrapping persisted tool output notices.
pub const PERSISTED_OUTPUT_CLOSING_TAG: &str = "</persisted-output>";

/// Default preview budget (in bytes) embedded inside `<persisted-output>`.
pub const PREVIEW_SIZE_BYTES: usize = 2_000;

/// Default inline character/byte threshold for shell command outputs before persisting to disk.
pub const BASH_MAX_OUTPUT_DEFAULT_CHARS: usize = 30_000;

/// Upper bound for `BASH_MAX_OUTPUT_LENGTH` overrides.
pub const BASH_MAX_OUTPUT_UPPER_LIMIT_CHARS: usize = 150_000;

/// Default inline character/byte threshold for generic / MCP tool outputs before persisting to disk.
pub const DEFAULT_MAX_TOOL_RESULT_CHARS: usize = 50_000;

/// Upper bound for an MCP tool's explicit output limit override.
pub const MAX_MCP_RESULT_SIZE_CHARS_OVERRIDE: usize = 500_000;

/// Maximum aggregate size (in bytes/chars) across all tool results in a single turn.
pub const MAX_TOOL_RESULTS_PER_MESSAGE_CHARS: usize = 200_000;

/// Maximum persisted file size written to `tool-results/` on disk (64 MiB).
pub const MAX_PERSISTED_TOOL_RESULT_BYTES: u64 = 64 * 1024 * 1024;

/// Environment variable overriding `BASH_MAX_OUTPUT_DEFAULT_CHARS`.
pub const BASH_MAX_OUTPUT_LENGTH_ENV: &str = "BASH_MAX_OUTPUT_LENGTH";

/// Resolves the effective inline output limit for shell commands.
///
/// Parses an optional `BASH_MAX_OUTPUT_LENGTH` value, clamping positive values to
/// `BASH_MAX_OUTPUT_UPPER_LIMIT_CHARS` and falling back to `BASH_MAX_OUTPUT_DEFAULT_CHARS`
/// when unset or invalid.
pub fn resolve_bash_max_output_chars(env_override: Option<&str>) -> usize {
    let Some(raw) = env_override.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return BASH_MAX_OUTPUT_DEFAULT_CHARS;
    };
    match raw.parse::<usize>() {
        Ok(value) if value > 0 => value.min(BASH_MAX_OUTPUT_UPPER_LIMIT_CHARS),
        _ => BASH_MAX_OUTPUT_DEFAULT_CHARS,
    }
}

/// Formats a byte count into a human-readable size string (e.g. `512 B`, `12.4 KB`, `3.2 MB`).
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let size = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if size < MB {
        let kb = size / KB;
        if (kb - kb.round()).abs() < 0.05 {
            format!("{:.0} KB", kb.round())
        } else {
            format!("{kb:.1} KB")
        }
    } else if size < GB {
        format!("{:.1} MB", size / MB)
    } else {
        format!("{:.1} GB", size / GB)
    }
}

/// Generates a UTF-8 safe preview of `content`, cutting at a newline boundary when
/// one exists in the second half of `max_bytes`.
pub fn generate_preview(content: &str, max_bytes: usize) -> (String, bool) {
    if content.len() <= max_bytes {
        return (content.to_string(), false);
    }
    if max_bytes == 0 {
        return (String::new(), true);
    }

    let safe_end = floor_char_boundary(content, max_bytes);
    let truncated = &content[..safe_end];
    let cut_point = truncated
        .rfind('\n')
        .filter(|&last_newline| last_newline > max_bytes / 2)
        .unwrap_or(safe_end);

    (content[..cut_point].to_string(), true)
}

/// Builds the `<persisted-output>` replacement notice shown to the model when a
/// tool output is saved to disk.
pub fn build_persisted_output_message(
    filepath: &str,
    original_size_bytes: u64,
    content_for_preview: &str,
) -> String {
    build_persisted_output_message_with_preview_budget(
        filepath,
        original_size_bytes,
        content_for_preview,
        PREVIEW_SIZE_BYTES,
    )
}

/// Builds the `<persisted-output>` replacement notice with an explicit preview byte budget.
pub fn build_persisted_output_message_with_preview_budget(
    filepath: &str,
    original_size_bytes: u64,
    content_for_preview: &str,
    preview_budget_bytes: usize,
) -> String {
    let cleaned = trim_leading_blank_lines(content_for_preview).trim_end();
    let (preview, has_more) = generate_preview(cleaned, preview_budget_bytes);
    let size_display = format_file_size(original_size_bytes);
    let preview_budget_display = format_file_size(preview_budget_bytes as u64);
    let trailing = if has_more { "\n...\n" } else { "\n" };
    let saved_notice = if original_size_bytes > MAX_PERSISTED_TOOL_RESULT_BYTES {
        let cap_display = format_file_size(MAX_PERSISTED_TOOL_RESULT_BYTES);
        format!("First {cap_display} saved to: {filepath}")
    } else {
        format!("Full output saved to: {filepath}")
    };

    format!(
        "{PERSISTED_OUTPUT_TAG}\nOutput too large ({size_display}). {saved_notice}\n\nPreview (first {preview_budget_display}):\n{preview}{trailing}{PERSISTED_OUTPUT_CLOSING_TAG}"
    )
}

/// Builds a `<persisted-output>` notice guaranteed to fit within `max_bytes`,
/// shrinking the preview budget if necessary. Returns `None` if even a 0-byte
/// preview cannot fit within `max_bytes`.
pub fn fit_persisted_output_message(
    filepath: &str,
    original_size_bytes: u64,
    content_for_preview: &str,
    max_bytes: usize,
) -> Option<String> {
    let mut preview_budget = PREVIEW_SIZE_BYTES;
    loop {
        let candidate = build_persisted_output_message_with_preview_budget(
            filepath,
            original_size_bytes,
            content_for_preview,
            preview_budget,
        );
        if candidate.len() <= max_bytes {
            return Some(candidate);
        }
        if preview_budget == 0 {
            return None;
        }
        let excess = candidate.len().saturating_sub(max_bytes);
        preview_budget = preview_budget.saturating_sub(excess.max(1));
    }
}

/// Returns `true` when `text` is already a `<persisted-output>` replacement
/// (either directly or immediately following an `\nOutput:\n` metadata header).
pub fn is_persisted_output_text(text: &str) -> bool {
    let trimmed = text.trim_end();
    if trimmed.starts_with(PERSISTED_OUTPUT_TAG) && trimmed.ends_with(PERSISTED_OUTPUT_CLOSING_TAG)
    {
        return true;
    }
    trimmed.split_once("\nOutput:\n").is_some_and(|(_, body)| {
        body.starts_with(PERSISTED_OUTPUT_TAG) && body.ends_with(PERSISTED_OUTPUT_CLOSING_TAG)
    })
}

/// Returns the non-empty placeholder injected when a tool succeeds with empty output.
pub fn empty_tool_result_message(tool_name: &str) -> String {
    let name = tool_name.trim();
    if name.is_empty() {
        "(tool completed with no output)".to_string()
    } else {
        format!("({name} completed with no output)")
    }
}

fn trim_leading_blank_lines(content: &str) -> &str {
    let mut rest = content;
    while let Some(newline_idx) = rest.find('\n') {
        if rest[..newline_idx].trim().is_empty() {
            rest = &rest[newline_idx + 1..];
        } else {
            break;
        }
    }
    rest
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    let mut idx = max_bytes.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
#[path = "../test/persisted_tests.rs"]
mod tests;
