use codex_app_server_protocol::ToolRequestUserInputOption;
use codex_app_server_protocol::ToolRequestUserInputParams;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use pretty_assertions::assert_eq;
use ratatui::style::Stylize;
use ratatui::text::Line;
use tokio::sync::mpsc::unbounded_channel;

use super::AskUserQuestionOverlay;
use super::PREVIEW_MAX_CONTENT_LINES;
use crate::app_event_sender::AppEventSender;
use crate::keymap::RuntimeKeymap;

#[test]
fn truncated_preview_shows_dimmed_hidden_line_count() {
    let request = ToolRequestUserInputParams {
        thread_id: "thread".into(),
        turn_id: "turn".into(),
        item_id: "item".into(),
        questions: vec![ToolRequestUserInputQuestion {
            id: "design".into(),
            header: "Design".into(),
            question: "Which layout?".into(),
            is_other: false,
            is_secret: false,
            multi_select: false,
            options: Some(vec![ToolRequestUserInputOption {
                label: "List".into(),
                description: String::new(),
                preview: Some("Row\n".repeat(PREVIEW_MAX_CONTENT_LINES + 2)),
            }]),
        }],
        is_blocking: true,
        is_plan_mode: false,
        auto_resolution_ms: None,
    };
    let (tx, _rx) = unbounded_channel();
    let overlay = AskUserQuestionOverlay::new_with_keymap(
        request,
        AppEventSender::new(tx),
        RuntimeKeymap::defaults(),
    );
    let lines = overlay.preview_right_lines(/*width*/ 30);
    let notice = &lines[PREVIEW_MAX_CONTENT_LINES + 1];
    insta::assert_snapshot!(notice.to_string(), @"├───── ✂ 2 lines hidden ─────┤");
    assert_eq!(notice, &Line::from(notice.to_string().dim()));
}
