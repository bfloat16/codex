use super::*;
use pretty_assertions::assert_eq;

#[test]
fn resolve_bash_max_output_chars_uses_default_and_clamps() {
    assert_eq!(
        resolve_bash_max_output_chars(/*env_override*/ None),
        BASH_MAX_OUTPUT_DEFAULT_CHARS
    );
    assert_eq!(
        resolve_bash_max_output_chars(Some("")),
        BASH_MAX_OUTPUT_DEFAULT_CHARS
    );
    assert_eq!(
        resolve_bash_max_output_chars(Some("not-a-number")),
        BASH_MAX_OUTPUT_DEFAULT_CHARS
    );
    assert_eq!(
        resolve_bash_max_output_chars(Some("0")),
        BASH_MAX_OUTPUT_DEFAULT_CHARS
    );
    assert_eq!(resolve_bash_max_output_chars(Some("45000")), 45_000);
    assert_eq!(
        resolve_bash_max_output_chars(Some("999999")),
        BASH_MAX_OUTPUT_UPPER_LIMIT_CHARS
    );
}

#[test]
fn format_file_size_formats_units() {
    assert_eq!(format_file_size(0), "0 B");
    assert_eq!(format_file_size(512), "512 B");
    assert_eq!(format_file_size(2000), "2 KB");
    assert_eq!(format_file_size(2048), "2 KB");
    assert_eq!(format_file_size(1536), "1.5 KB");
    assert_eq!(format_file_size(2 * 1024 * 1024), "2.0 MB");
}

#[test]
fn generate_preview_prefers_newline_boundary_and_respects_utf8() {
    let lines = (1..=30)
        .map(|i| format!("line-{i:02}\n"))
        .collect::<String>();
    let (preview, has_more) = generate_preview(&lines, /*max_bytes*/ 60);
    assert!(has_more);
    assert!(preview.len() <= 60);
    assert!(preview.ends_with("line-07"), "preview was: {preview:?}");

    // Multi-byte UTF-8 boundary without newlines
    let emoji = "🦀".repeat(20);
    let (emoji_preview, emoji_more) = generate_preview(&emoji, /*max_bytes*/ 10);
    assert!(emoji_more);
    assert_eq!(emoji_preview, "🦀🦀");
}

#[test]
fn build_persisted_output_message_matches_claude_format() {
    let content = format!("\n\nfirst line\n{}", "x".repeat(3000));
    let message = build_persisted_output_message(
        "/tmp/tasks/sess/tool-results/call_1.txt",
        128_000,
        &content,
    );
    assert!(message.starts_with("<persisted-output>\nOutput too large (125 KB). Full output saved to: /tmp/tasks/sess/tool-results/call_1.txt\n\nPreview (first 2 KB):\nfirst line\n"));
    assert!(message.ends_with("\n...\n</persisted-output>"));
    assert!(is_persisted_output_text(&message));
    assert!(is_persisted_output_text(&format!(
        "Chunk ID: abc\nOutput:\n{message}"
    )));
    assert!(!is_persisted_output_text(
        "normal text with <persisted-output> inside"
    ));
    assert!(!is_persisted_output_text(
        "<persisted-output>\nunclosed log line"
    ));

    // Over 64 MiB cap notice
    let capped = build_persisted_output_message(
        "/tmp/tasks/sess/tool-results/call_huge.txt",
        MAX_PERSISTED_TOOL_RESULT_BYTES + 1024,
        "head",
    );
    assert!(capped.contains("First 64.0 MB saved to: /tmp/tasks/sess/tool-results/call_huge.txt"));
}

#[test]
fn fit_persisted_output_message_shrinks_preview_to_exact_budget() {
    let content = "line-content-0123456789\n".repeat(200);
    let fitted = fit_persisted_output_message(
        "/tmp/tool-results/c1.txt",
        content.len() as u64,
        &content,
        /*max_bytes*/ 400,
    )
    .expect("should fit within 400 bytes");
    assert!(fitted.len() <= 400, "got {} bytes", fitted.len());
    assert!(is_persisted_output_text(&fitted));

    // Impossible budget returns None
    assert_eq!(
        fit_persisted_output_message(
            "/tmp/tool-results/c1.txt",
            content.len() as u64,
            &content,
            /*max_bytes*/ 32,
        ),
        None
    );
}

#[test]
fn empty_tool_result_message_handles_named_and_blank_tools() {
    assert_eq!(
        empty_tool_result_message("mcp__github__list"),
        "(mcp__github__list completed with no output)"
    );
    assert_eq!(
        empty_tool_result_message("  "),
        "(tool completed with no output)"
    );
}
