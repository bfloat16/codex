use super::*;
use codex_app_server_protocol::ToolRequestUserInputAnswer;
use codex_app_server_protocol::ToolRequestUserInputOption;
use codex_app_server_protocol::ToolRequestUserInputOutcome;
use codex_app_server_protocol::ToolRequestUserInputParams;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use codex_app_server_protocol::ToolRequestUserInputResponse;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::collections::HashMap;
use tokio::sync::mpsc::unbounded_channel;

use crate::app_command::AppCommand;
use crate::app_event::AppEvent;
use crate::render::renderable::Renderable;

fn render_to_string(overlay: &AskUserQuestionOverlay, width: u16) -> String {
    let height = overlay.desired_height(width);
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    overlay.render(area, &mut buf);
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn single_question_params(is_plan_mode: bool) -> ToolRequestUserInputParams {
    ToolRequestUserInputParams {
        thread_id: "thread-1".to_string(),
        turn_id: "turn-1".to_string(),
        item_id: "call-1".to_string(),
        questions: vec![ToolRequestUserInputQuestion {
            id: "Which database should we use?".to_string(),
            header: "Database".to_string(),
            question: "Which database should we use?".to_string(),
            is_other: true,
            is_secret: false,
            multi_select: false,
            options: Some(vec![
                ToolRequestUserInputOption {
                    label: "PostgreSQL (Recommended)".to_string(),
                    description: "Strong relational guarantees and JSONB support.".to_string(),
                    preview: None,
                },
                ToolRequestUserInputOption {
                    label: "SQLite".to_string(),
                    description: "Zero-config embedded file database.".to_string(),
                    preview: None,
                },
            ]),
        }],
        is_blocking: true,
        is_plan_mode,
        auto_resolution_ms: None,
    }
}

fn multi_question_params() -> ToolRequestUserInputParams {
    ToolRequestUserInputParams {
        thread_id: "thread-1".to_string(),
        turn_id: "turn-2".to_string(),
        item_id: "call-2".to_string(),
        questions: vec![
            ToolRequestUserInputQuestion {
                id: "Which auth method?".to_string(),
                header: "Auth".to_string(),
                question: "Which auth method?".to_string(),
                is_other: true,
                is_secret: false,
                multi_select: false,
                options: Some(vec![
                    ToolRequestUserInputOption {
                        label: "OAuth 2.0 (Recommended)".to_string(),
                        description: "Delegated provider sign-in.".to_string(),
                        preview: None,
                    },
                    ToolRequestUserInputOption {
                        label: "API Key".to_string(),
                        description: "Static bearer token.".to_string(),
                        preview: None,
                    },
                ]),
            },
            ToolRequestUserInputQuestion {
                id: "Which features to enable?".to_string(),
                header: "Features".to_string(),
                question: "Which features to enable?".to_string(),
                is_other: true,
                is_secret: false,
                multi_select: true,
                options: Some(vec![
                    ToolRequestUserInputOption {
                        label: "Audit logs".to_string(),
                        description: "Record security events.".to_string(),
                        preview: None,
                    },
                    ToolRequestUserInputOption {
                        label: "Rate limits".to_string(),
                        description: "Protect endpoints from bursts.".to_string(),
                        preview: None,
                    },
                ]),
            },
        ],
        is_blocking: true,
        is_plan_mode: true,
        auto_resolution_ms: None,
    }
}

fn preview_question_params() -> ToolRequestUserInputParams {
    ToolRequestUserInputParams {
        thread_id: "thread-1".to_string(),
        turn_id: "turn-3".to_string(),
        item_id: "call-3".to_string(),
        questions: vec![ToolRequestUserInputQuestion {
            id: "Which layout do you prefer?".to_string(),
            header: "Layout".to_string(),
            question: "Which layout do you prefer?".to_string(),
            is_other: false,
            is_secret: false,
            multi_select: false,
            options: Some(vec![
                ToolRequestUserInputOption {
                    label: "Sidebar".to_string(),
                    description: "Persistent left navigation.".to_string(),
                    preview: Some("```\n[Nav] | [Content]\n```".to_string()),
                },
                ToolRequestUserInputOption {
                    label: "Topbar".to_string(),
                    description: "Horizontal tab bar.".to_string(),
                    preview: Some("```\n[Tab1][Tab2]\n[Content]\n```".to_string()),
                },
            ]),
        }],
        is_blocking: true,
        is_plan_mode: false,
        auto_resolution_ms: None,
    }
}

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn single_question_auto_submits_and_hides_tab_bar() {
    let (tx, mut rx) = unbounded_channel();
    let mut overlay = AskUserQuestionOverlay::new_with_keymap(
        single_question_params(/*is_plan_mode*/ false),
        AppEventSender::new(tx),
        RuntimeKeymap::defaults(),
    );

    let rendered = render_to_string(&overlay, 72);
    insta::assert_snapshot!("ask_user_question_single_select", rendered);
    assert!(!rendered.contains("✓ Submit"));

    overlay.handle_key_event(press(KeyCode::Enter));
    assert!(overlay.is_complete());

    let mut submitted = None;
    let mut saw_history_cell = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AppEvent::InsertHistoryCell(_) => saw_history_cell = true,
            AppEvent::CodexOp(AppCommand::UserInputAnswer { id, response }) => {
                submitted = Some((id, response));
            }
            _ => {}
        }
    }
    assert!(saw_history_cell);
    let mut expected_answers = HashMap::new();
    expected_answers.insert(
        "Which database should we use?".to_string(),
        ToolRequestUserInputAnswer {
            answers: vec!["PostgreSQL (Recommended)".to_string()],
            notes: None,
        },
    );
    assert_eq!(
        submitted,
        Some((
            "turn-1".to_string(),
            ToolRequestUserInputResponse {
                answers: expected_answers,
                outcome: ToolRequestUserInputOutcome::Submitted,
            },
        ))
    );
}

#[test]
fn multi_question_and_multi_select_flow_through_review_tab() {
    let (tx, mut rx) = unbounded_channel();
    let mut overlay = AskUserQuestionOverlay::new_with_keymap(
        multi_question_params(),
        AppEventSender::new(tx),
        RuntimeKeymap::defaults(),
    );

    // Select option 1 on question 1 -> auto-advances to question 2 (multi-select).
    overlay.handle_key_event(press(KeyCode::Char('1')));
    assert!(!overlay.is_complete());

    // Toggle both options and type a custom Other entry.
    overlay.handle_key_event(press(KeyCode::Char('1')));
    overlay.handle_key_event(press(KeyCode::Char('2')));
    overlay.handle_key_event(press(KeyCode::Char('3')));
    for ch in "SSO".chars() {
        overlay.handle_key_event(press(KeyCode::Char(ch)));
    }
    let multi_rendered = render_to_string(&overlay, 76);
    insta::assert_snapshot!("ask_user_question_multi_select", multi_rendered);

    // Press Enter in Other -> focuses Submit button; Enter advances to Review tab.
    overlay.handle_key_event(press(KeyCode::Enter));
    overlay.handle_key_event(press(KeyCode::Enter));
    assert!(overlay.is_review_tab());

    let review_rendered = render_to_string(&overlay, 76);
    insta::assert_snapshot!("ask_user_question_review_tab", review_rendered);

    // Confirm submission on Review tab.
    overlay.handle_key_event(press(KeyCode::Enter));
    assert!(overlay.is_complete());

    let mut submitted = None;
    while let Ok(ev) = rx.try_recv() {
        if let AppEvent::CodexOp(AppCommand::UserInputAnswer { id, response }) = ev {
            submitted = Some((id, response));
        }
    }
    let (_, response) = submitted.expect("submitted response");
    assert_eq!(response.outcome, ToolRequestUserInputOutcome::Submitted);
    assert_eq!(
        response.answers["Which auth method?"].answers,
        vec!["OAuth 2.0 (Recommended)".to_string()]
    );
    assert_eq!(
        response.answers["Which features to enable?"].answers,
        vec![
            "Audit logs".to_string(),
            "Rate limits".to_string(),
            "SSO".to_string(),
        ]
    );
}

#[test]
fn preview_question_supports_live_preview_and_notes_without_auto_submitting_on_digit() {
    let (tx, mut rx) = unbounded_channel();
    let mut overlay = AskUserQuestionOverlay::new_with_keymap(
        preview_question_params(),
        AppEventSender::new(tx),
        RuntimeKeymap::defaults(),
    );

    // Pressing '2' moves focus to Topbar preview without submitting.
    overlay.handle_key_event(press(KeyCode::Char('2')));
    assert!(!overlay.is_complete());

    // Press 'n' to add notes, type note, press Enter to finish notes.
    overlay.handle_key_event(press(KeyCode::Char('n')));
    for ch in "Keep header compact".chars() {
        overlay.handle_key_event(press(KeyCode::Char(ch)));
    }
    overlay.handle_key_event(press(KeyCode::Enter));

    let rendered = render_to_string(&overlay, 80);
    insta::assert_snapshot!("ask_user_question_preview_side_by_side", rendered);

    // Enter submits Topbar directly because focus stayed on Topbar after exiting Notes!
    overlay.handle_key_event(press(KeyCode::Enter));
    assert!(overlay.is_complete());

    let mut submitted = None;
    while let Ok(ev) = rx.try_recv() {
        if let AppEvent::CodexOp(AppCommand::UserInputAnswer { response, .. }) = ev {
            submitted = Some(response);
        }
    }
    let response = submitted.expect("submitted response");
    assert_eq!(
        response.answers["Which layout do you prefer?"].answers,
        vec!["Topbar".to_string()]
    );
    assert_eq!(
        response.answers["Which layout do you prefer?"]
            .notes
            .as_deref(),
        Some("Keep header compact")
    );
}

#[test]
fn esc_declines_inserts_history_cell_and_interrupts_turn() {
    let (tx, mut rx) = unbounded_channel();
    let mut overlay = AskUserQuestionOverlay::new_with_keymap(
        single_question_params(/*is_plan_mode*/ false),
        AppEventSender::new(tx),
        RuntimeKeymap::defaults(),
    );

    overlay.handle_key_event(press(KeyCode::Esc));
    assert!(overlay.is_complete());

    let mut saw_declined_cell = false;
    let mut saw_interrupt = false;
    while let Ok(ev) = rx.try_recv() {
        match ev {
            AppEvent::InsertHistoryCell(cell) => {
                let text = cell
                    .display_lines(80)
                    .into_iter()
                    .map(|l| l.to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                if text.contains("User declined to answer questions") {
                    saw_declined_cell = true;
                }
            }
            AppEvent::CodexOp(AppCommand::Interrupt) => saw_interrupt = true,
            _ => {}
        }
    }
    assert!(saw_declined_cell);
    assert!(saw_interrupt);
}

#[test]
fn plan_mode_footer_supports_skip_interview_and_chat_about_this() {
    let (tx, mut rx) = unbounded_channel();
    let mut overlay = AskUserQuestionOverlay::new_with_keymap(
        single_question_params(/*is_plan_mode*/ true),
        AppEventSender::new(tx),
        RuntimeKeymap::defaults(),
    );

    // Move down past 2 options + Other + Chat about this -> Skip interview.
    overlay.handle_key_event(press(KeyCode::Down));
    overlay.handle_key_event(press(KeyCode::Down));
    overlay.handle_key_event(press(KeyCode::Down));
    overlay.handle_key_event(press(KeyCode::Down));
    overlay.handle_key_event(press(KeyCode::Enter));
    assert!(overlay.is_complete());

    let mut submitted = None;
    while let Ok(ev) = rx.try_recv() {
        if let AppEvent::CodexOp(AppCommand::UserInputAnswer { response, .. }) = ev {
            submitted = Some(response);
        }
    }
    assert_eq!(
        submitted.expect("response").outcome,
        ToolRequestUserInputOutcome::SkipInterview
    );
}

#[test]
fn many_questions_allow_partial_answers_and_skipping_freeform() {
    let (tx, mut rx) = unbounded_channel();
    let questions = (1..=6)
        .map(|i| ToolRequestUserInputQuestion {
            id: format!("Question {i}?"),
            header: format!("Topic {i}"),
            question: format!("Question {i}?"),
            is_other: true,
            is_secret: false,
            multi_select: false,
            options: if i == 2 {
                None
            } else {
                Some(vec![
                    ToolRequestUserInputOption {
                        label: format!("Opt {i}A"),
                        description: String::new(),
                        preview: None,
                    },
                    ToolRequestUserInputOption {
                        label: format!("Opt {i}B"),
                        description: String::new(),
                        preview: None,
                    },
                ])
            },
        })
        .collect();
    let mut overlay = AskUserQuestionOverlay::new_with_keymap(
        ToolRequestUserInputParams {
            thread_id: "thread-1".to_string(),
            turn_id: "turn-6".to_string(),
            item_id: "call-6".to_string(),
            questions,
            is_blocking: true,
            is_plan_mode: false,
            auto_resolution_ms: None,
        },
        AppEventSender::new(tx),
        RuntimeKeymap::defaults(),
    );

    // Answer Q1 only -> auto-advances to Q2 (freeform-only).
    overlay.handle_key_event(press(KeyCode::Char('1')));
    // Tab skips Q2..Q6 straight to the Review & Submit tab!
    for _ in 0..5 {
        overlay.handle_key_event(press(KeyCode::Tab));
    }
    assert!(overlay.is_review_tab());
    let rendered = render_to_string(&overlay, 76);
    assert!(rendered.contains("1/6 answered · unanswered questions will be skipped"));
    assert!(rendered.contains("Topic 1: Opt 1A"));
    assert!(rendered.contains("Topic 2: (skipped)"));
    assert!(rendered.contains("Submit answers"));

    // Confirm submit with only Q1 answered.
    overlay.handle_key_event(press(KeyCode::Enter));
    assert!(overlay.is_complete());

    let mut submitted = None;
    while let Ok(ev) = rx.try_recv() {
        if let AppEvent::CodexOp(AppCommand::UserInputAnswer { response, .. }) = ev {
            submitted = Some(response);
        }
    }
    let response = submitted.expect("submitted partial response");
    assert_eq!(response.outcome, ToolRequestUserInputOutcome::Submitted);
    assert_eq!(response.answers.len(), 1);
    assert_eq!(response.answers["Question 1?"].answers, vec!["Opt 1A"]);
}
