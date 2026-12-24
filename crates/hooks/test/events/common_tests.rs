use codex_protocol::protocol::HookEventName;
use pretty_assertions::assert_eq;

use super::matcher_pattern_for_event;
use super::matches_matcher;
use super::validate_matcher_pattern;

#[test]
fn matcher_omitted_matches_all_occurrences() {
    assert!(matches_matcher(/*matcher*/ None, Some("Bash")));
    assert!(matches_matcher(/*matcher*/ None, Some("Write")));
}

#[test]
fn matcher_star_matches_all_occurrences() {
    assert!(matches_matcher(Some("*"), Some("Bash")));
    assert!(matches_matcher(Some("*"), Some("Edit")));
    assert_eq!(validate_matcher_pattern("*"), Ok(()));
}

#[test]
fn matcher_empty_string_matches_all_occurrences() {
    assert!(matches_matcher(Some(""), Some("Bash")));
    assert!(matches_matcher(Some(""), Some("SessionStart")));
    assert_eq!(validate_matcher_pattern(""), Ok(()));
}

#[test]
fn exact_matcher_supports_pipe_alternatives() {
    assert!(matches_matcher(Some("Edit|Write"), Some("Edit")));
    assert!(matches_matcher(Some("Edit|Write"), Some("Write")));
    assert!(!matches_matcher(Some("Edit|Write"), Some("Bash")));
    assert_eq!(validate_matcher_pattern("Edit|Write"), Ok(()));
}

#[test]
fn literal_matcher_uses_exact_matching() {
    assert!(matches_matcher(Some("Bash"), Some("Bash")));
    assert!(!matches_matcher(Some("Bash"), Some("BashOutput")));
    assert!(matches_matcher(
        Some("mcp__memory__create_entities"),
        Some("mcp__memory__create_entities")
    ));
    assert!(!matches_matcher(
        Some("mcp__memory"),
        Some("mcp__memory__create_entities")
    ));
    assert_eq!(validate_matcher_pattern("mcp__memory"), Ok(()));
}

#[test]
fn matcher_uses_regex_when_it_contains_regex_characters() {
    assert!(matches_matcher(Some("^Bash"), Some("BashOutput")));
    assert_eq!(validate_matcher_pattern("^Bash"), Ok(()));
}

#[test]
fn mcp_matchers_support_regex_wildcards() {
    assert!(matches_matcher(
        Some("mcp__memory__.*"),
        Some("mcp__memory__create_entities")
    ));
    assert!(matches_matcher(
        Some("mcp__.*__write.*"),
        Some("mcp__filesystem__write_file")
    ));
    assert!(!matches_matcher(
        Some("mcp__.*__write.*"),
        Some("mcp__filesystem__read_file")
    ));
    assert_eq!(validate_matcher_pattern("mcp__memory__.*"), Ok(()));
}

#[test]
fn matcher_supports_anchored_regexes() {
    assert!(matches_matcher(Some("^Bash$"), Some("Bash")));
    assert!(!matches_matcher(Some("^Bash$"), Some("BashOutput")));
    assert_eq!(validate_matcher_pattern("^Bash$"), Ok(()));
}

#[test]
fn invalid_regex_is_rejected() {
    assert!(validate_matcher_pattern("[").is_err());
    assert!(!matches_matcher(Some("["), Some("Bash")));
}

#[test]
fn unsupported_events_ignore_matchers() {
    assert_eq!(
        matcher_pattern_for_event(HookEventName::UserPromptSubmit, Some("^hello")),
        None
    );
    assert_eq!(
        matcher_pattern_for_event(HookEventName::Stop, Some("^done$")),
        None
    );
    assert_eq!(
        matcher_pattern_for_event(HookEventName::Interrupt, Some("^interrupted$")),
        None
    );
}

#[test]
fn supported_events_keep_matchers() {
    assert_eq!(
        matcher_pattern_for_event(HookEventName::PreToolUse, Some("Bash")),
        Some("Bash")
    );
    assert_eq!(
        matcher_pattern_for_event(HookEventName::PostToolUse, Some("Edit|Write")),
        Some("Edit|Write")
    );
    assert_eq!(
        matcher_pattern_for_event(HookEventName::SessionStart, Some("startup|resume")),
        Some("startup|resume")
    );
    assert_eq!(
        matcher_pattern_for_event(HookEventName::SessionEnd, Some("clear|other")),
        Some("clear|other")
    );
    assert_eq!(
        matcher_pattern_for_event(HookEventName::PreCompact, Some("^auto$")),
        Some("^auto$")
    );
    assert_eq!(
        matcher_pattern_for_event(HookEventName::PostCompact, Some("manual|auto")),
        Some("manual|auto")
    );
}
