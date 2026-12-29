use super::*;
use codex_app_server_protocol::ToolRequestUserInputAnswer;
use codex_app_server_protocol::ToolRequestUserInputOption;
use codex_app_server_protocol::ToolRequestUserInputOutcome;
use codex_app_server_protocol::ToolRequestUserInputParams;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use codex_app_server_protocol::ToolRequestUserInputResponse;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn ask_user_question_opens_during_work_and_submits_the_selected_scope() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(/*model_override*/ None).await;
    handle_turn_started(&mut chat, "turn-1");
    chat.bottom_pane.set_animations_enabled(/*enabled*/ false);
    chat.bottom_pane
        .set_composer_text("unfinished draft".into(), Vec::new(), Vec::new());
    let question = "The affected packages passed. Run the entire workspace test suite too?";
    let options = ["Run all", "Keep focused"].map(|label| ToolRequestUserInputOption {
        label: label.to_string(),
        description: String::new(),
        preview: None,
    });
    chat.handle_server_request(
        ServerRequest::ToolRequestUserInput {
            request_id: AppServerRequestId::Integer(7),
            params: ToolRequestUserInputParams {
                thread_id: "thread-1".into(),
                turn_id: "turn-1".into(),
                item_id: "ask-scope".into(),
                is_blocking: true,
                is_plan_mode: false,
                auto_resolution_ms: None,
                questions: vec![ToolRequestUserInputQuestion {
                    id: question.into(),
                    question: question.into(),
                    header: "Tests".into(),
                    is_other: true,
                    is_secret: false,
                    multi_select: false,
                    options: Some(options.into()),
                }],
            },
        },
        /*replay_kind*/ None,
    );
    assert!(chat.bottom_pane.has_active_view());
    chat.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    insta::assert_snapshot!(
        "scope_question_dialog",
        render_bottom_popup(&chat, /*width*/ 80)
    );
    chat.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(!chat.bottom_pane.has_active_view());
    assert!(render_bottom_popup(&chat, /*width*/ 80).contains("unfinished draft"));
    let answers = std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::CodexOp(Op::UserInputAnswer { id, response }) => Some((id, response)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        answers,
        vec![(
            "turn-1".to_string(),
            ToolRequestUserInputResponse {
                answers: HashMap::from([(
                    question.to_string(),
                    ToolRequestUserInputAnswer {
                        answers: vec!["Keep focused".into()],
                        notes: None
                    }
                )]),
                outcome: ToolRequestUserInputOutcome::Submitted,
            }
        )]
    );
}
