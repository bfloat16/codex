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
    }) as Arc<dyn HistoryCell>);

    assert!(has_backtrack_target(&cells));
}

#[test]
fn backtrack_code_summary_aggregates_multiple_file_changes() {
    let cwd = std::path::Path::new("/tmp/project");
    let cells = crate::history_cell::new_patch_events(
        std::collections::HashMap::from([
            (
                std::path::PathBuf::from("src/new.rs"),
                crate::diff_model::FileChange::Add {
                    content: "one\ntwo\n".to_string(),
                },
            ),
            (
                std::path::PathBuf::from("src/old.rs"),
                crate::diff_model::FileChange::Delete {
                    content: "old\n".to_string(),
                },
            ),
        ]),
        cwd,
    )
    .into_iter()
    .map(|cell| Arc::new(cell) as Arc<dyn HistoryCell>)
    .collect::<Vec<_>>();

    let summary = backtrack_code_summary(&cells);

    assert_eq!(
        render_lines(std::slice::from_ref(&summary)),
        vec!["2 files changed (+2 -1)"]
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
