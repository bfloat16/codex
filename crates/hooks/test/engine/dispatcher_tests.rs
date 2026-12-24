use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookSource;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;

use super::ConfiguredHandler;
use super::ConfiguredHandlerKind;
use super::select_handlers;
use super::select_handlers_for_matcher_inputs;

fn make_handler(
    event_name: HookEventName,
    matcher: Option<&str>,
    command: &str,
    display_order: i64,
) -> ConfiguredHandler {
    ConfiguredHandler {
        builtin: false,
        event_name,
        matcher: matcher.map(str::to_owned),
        timeout_sec: 5,
        status_message: None,
        additional_context_limit: Default::default(),
        source_path: test_path_buf("/tmp/hooks.json").abs().into(),
        source: HookSource::User,
        display_order,
        kind: ConfiguredHandlerKind::Command {
            command: command.to_string(),
            r#async: false,
            env: std::collections::HashMap::new(),
        },
    }
}

#[test]
fn select_handlers_keeps_duplicate_stop_handlers() {
    let handlers = vec![
        make_handler(
            HookEventName::Stop,
            /*matcher*/ None,
            "echo same",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::Stop,
            /*matcher*/ None,
            "echo same",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(&handlers, HookEventName::Stop, /*matcher_input*/ None);

    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].display_order, 0);
    assert_eq!(selected[1].display_order, 1);
}

#[test]
fn select_handlers_ignores_interrupt_matchers() {
    let handlers = vec![
        make_handler(
            HookEventName::Interrupt,
            Some("^interrupted$"),
            "echo first",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::Interrupt,
            /*matcher*/ None,
            "echo second",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(
        &handlers,
        HookEventName::Interrupt,
        /*matcher_input*/ None,
    );

    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].display_order, 0);
    assert_eq!(selected[1].display_order, 1);
}

#[test]
fn select_handlers_keeps_overlapping_session_start_matchers() {
    let handlers = vec![
        make_handler(
            HookEventName::SessionStart,
            Some("start.*"),
            "echo same",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::SessionStart,
            Some("^startup$"),
            "echo same",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(&handlers, HookEventName::SessionStart, Some("startup"));

    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].display_order, 0);
    assert_eq!(selected[1].display_order, 1);
}

#[test]
fn compact_hooks_match_trigger() {
    let handlers = vec![
        make_handler(
            HookEventName::PreCompact,
            Some("manual"),
            "echo manual",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::PreCompact,
            Some("auto"),
            "echo auto",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(&handlers, HookEventName::PreCompact, Some("manual"));

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].display_order, 0);
}

#[test]
fn pre_tool_use_matches_tool_name() {
    let handlers = vec![
        make_handler(
            HookEventName::PreToolUse,
            Some("^Bash$"),
            "echo same",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::PreToolUse,
            Some("^Edit$"),
            "echo same",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(&handlers, HookEventName::PreToolUse, Some("Bash"));

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].display_order, 0);
}

#[test]
fn post_tool_use_matches_tool_name() {
    let handlers = vec![
        make_handler(
            HookEventName::PostToolUse,
            Some("^Bash$"),
            "echo same",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::PostToolUse,
            Some("^Edit$"),
            "echo same",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(&handlers, HookEventName::PostToolUse, Some("Bash"));

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].display_order, 0);
}

#[test]
fn pre_tool_use_star_matcher_matches_all_tools() {
    let handlers = vec![
        make_handler(
            HookEventName::PreToolUse,
            Some("*"),
            "echo same",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::PreToolUse,
            Some("^Edit$"),
            "echo same",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(&handlers, HookEventName::PreToolUse, Some("Bash"));

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].display_order, 0);
}

#[test]
fn pre_tool_use_regex_alternation_matches_each_tool_name() {
    let handlers = vec![make_handler(
        HookEventName::PreToolUse,
        Some("Edit|Write"),
        "echo same",
        /*display_order*/ 0,
    )];

    let selected_edit = select_handlers(&handlers, HookEventName::PreToolUse, Some("Edit"));
    let selected_write = select_handlers(&handlers, HookEventName::PreToolUse, Some("Write"));
    let selected_bash = select_handlers(&handlers, HookEventName::PreToolUse, Some("Bash"));

    assert_eq!(selected_edit.len(), 1);
    assert_eq!(selected_write.len(), 1);
    assert_eq!(selected_bash.len(), 0);
}

#[test]
fn pre_tool_use_aliases_match_once_per_handler() {
    let handlers = vec![
        make_handler(
            HookEventName::PreToolUse,
            Some("^apply_patch$"),
            "echo apply_patch",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::PreToolUse,
            Some("^Write$"),
            "echo write",
            /*display_order*/ 1,
        ),
        make_handler(
            HookEventName::PreToolUse,
            Some("^Edit$"),
            "echo edit",
            /*display_order*/ 2,
        ),
        make_handler(
            HookEventName::PreToolUse,
            Some("apply_patch|Write|Edit"),
            "echo combined",
            /*display_order*/ 3,
        ),
    ];

    let selected = select_handlers_for_matcher_inputs(
        &handlers,
        HookEventName::PreToolUse,
        &["apply_patch", "Write", "Edit"],
    );

    assert_eq!(selected.len(), 4);
    assert_eq!(
        selected
            .iter()
            .map(|handler| handler.display_order)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3],
    );
}

#[test]
fn user_prompt_submit_ignores_matcher() {
    let handlers = vec![
        make_handler(
            HookEventName::UserPromptSubmit,
            Some("^hello"),
            "echo first",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::UserPromptSubmit,
            Some("["),
            "echo second",
            /*display_order*/ 1,
        ),
    ];

    let selected = select_handlers(
        &handlers,
        HookEventName::UserPromptSubmit,
        /*matcher_input*/ None,
    );

    assert_eq!(selected.len(), 2);
    assert_eq!(selected[0].display_order, 0);
    assert_eq!(selected[1].display_order, 1);
}

#[test]
fn select_handlers_preserves_declaration_order() {
    let handlers = vec![
        make_handler(
            HookEventName::Stop,
            /*matcher*/ None,
            "first",
            /*display_order*/ 0,
        ),
        make_handler(
            HookEventName::Stop,
            /*matcher*/ None,
            "second",
            /*display_order*/ 1,
        ),
        make_handler(
            HookEventName::Stop,
            /*matcher*/ None,
            "third",
            /*display_order*/ 2,
        ),
    ];

    let selected = select_handlers(&handlers, HookEventName::Stop, /*matcher_input*/ None);

    assert_eq!(selected, handlers);
}
