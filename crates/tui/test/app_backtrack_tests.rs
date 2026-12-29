use super::*;
use crate::history_cell::AgentMessageCell;
use crate::history_cell::HistoryCell;
use pretty_assertions::assert_eq;
use ratatui::prelude::Line;
use ratatui::style::Color;
use std::sync::Arc;

fn render_lines(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect()
}

#[test]
fn agent_group_count_ignores_context_compacted_marker() {
    let cells: Vec<Arc<dyn HistoryCell>> = vec![
        Arc::new(AgentMessageCell::new(
            vec![Line::from("first")],
            /*is_first_line*/ true,
        )) as Arc<dyn HistoryCell>,
        Arc::new(crate::history_cell::new_info_event(
            "Context compacted".to_string(),
            /*hint*/ None,
        )) as Arc<dyn HistoryCell>,
        Arc::new(AgentMessageCell::new(
            vec![Line::from("second")],
            /*is_first_line*/ true,
        )) as Arc<dyn HistoryCell>,
    ];

    assert_eq!(agent_group_count(&cells), 2);
}

#[test]
fn backtrack_target_requires_user_message() {
    let mut cells: Vec<Arc<dyn HistoryCell>> = vec![
        Arc::new(AgentMessageCell::new(
            vec![Line::from("assistant")],
            /*is_first_line*/ true,
        )) as Arc<dyn HistoryCell>,
        Arc::new(crate::history_cell::new_info_event(
            "Context compacted".to_string(),
            /*hint*/ None,
        )) as Arc<dyn HistoryCell>,
    ];

    assert!(!has_backtrack_target(&cells));

    cells.push(Arc::new(UserHistoryCell {
        message: "hello".to_string(),
        text_elements: Vec::new(),
        local_image_paths: Vec::new(),
        remote_image_urls: Vec::new(),
        local_audio_paths: Vec::new(),
        remote_audio_urls: Vec::new(),
        turn_id: Some("turn-1".to_string()),
    }) as Arc<dyn HistoryCell>);

    assert!(has_backtrack_target(&cells));
}

#[test]
fn backtrack_allows_prompts_before_compaction_boundary() {
    let mut cells: Vec<Arc<dyn HistoryCell>> = vec![
        Arc::new(UserHistoryCell {
            message: "before compact".to_string(),
            text_elements: Vec::new(),
            local_image_paths: Vec::new(),
            remote_image_urls: Vec::new(),
            local_audio_paths: Vec::new(),
            remote_audio_urls: Vec::new(),
            turn_id: Some("turn-1".to_string()),
        }) as Arc<dyn HistoryCell>,
        Arc::new(CompactionBoundaryCell::new("Context compacted".to_string()))
            as Arc<dyn HistoryCell>,
    ];

    assert!(has_compaction_boundary(&cells));
    assert!(has_backtrack_target(&cells));
    assert_eq!(user_count(&cells), 1);
    assert_eq!(user_position_by_turn_id(&cells, "turn-1"), Some(0));

    cells.push(Arc::new(UserHistoryCell {
        message: "after compact".to_string(),
        text_elements: Vec::new(),
        local_image_paths: Vec::new(),
        remote_image_urls: Vec::new(),
        local_audio_paths: Vec::new(),
        remote_audio_urls: Vec::new(),
        turn_id: Some("turn-2".to_string()),
    }) as Arc<dyn HistoryCell>);

    assert!(has_backtrack_target(&cells));
    assert_eq!(user_count(&cells), 2);
    assert_eq!(user_position_by_turn_id(&cells, "turn-1"), Some(0));
    assert_eq!(user_position_by_turn_id(&cells, "turn-2"), Some(2));
}

#[test]
fn format_checkpoint_summary_aggregates_multiple_file_changes() {
    let summary = format_checkpoint_summary(&ThreadRewindCheckpointSummary {
        checkpoint_id: "turn-1".to_string(),
        can_restore: true,
        files_changed: vec![
            codex_utils_path_uri::LegacyAppPathString::from(
                codex_utils_path_uri::PathUri::parse("file:///tmp/project/src/new.rs")
                    .expect("path uri"),
            ),
            codex_utils_path_uri::LegacyAppPathString::from(
                codex_utils_path_uri::PathUri::parse("file:///tmp/project/src/old.rs")
                    .expect("path uri"),
            ),
        ],
        insertions: 2,
        deletions: 1,
    });

    assert_eq!(
        render_lines(std::slice::from_ref(&summary)),
        vec!["2 files changed +2 -1"]
    );
    assert_eq!(summary.spans[1].style.fg, Some(Color::Green));
    assert_eq!(summary.spans[3].style.fg, Some(Color::Red));
}

#[test]
fn backtrack_unavailable_info_message_snapshot() {
    let cell = crate::history_cell::new_info_event(
        NO_PREVIOUS_MESSAGE_TO_EDIT.to_string(),
        /*hint*/ None,
    );
    let rendered = render_lines(&cell.display_lines(/*width*/ 80)).join("\n");

    insta::assert_snapshot!(rendered);
}

#[test]
fn rewind_slash_command_and_aliases_are_available_during_task() {
    use crate::slash_command::SlashCommand;
    use std::str::FromStr;

    assert!(SlashCommand::Rewind.available_during_task());
    for name in ["rewind", "undo", "checkpoint"] {
        assert_eq!(
            SlashCommand::from_str(name),
            Ok(SlashCommand::Rewind),
            "expected /{name} to resolve to SlashCommand::Rewind"
        );
    }
}
