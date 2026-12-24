use std::sync::Arc;

use codex_extension_items::ExtensionItem;
use codex_extension_items::image_generation::ImageGenerationItem;
use codex_extension_items::web_search::WebSearchItem;
use codex_protocol::items::TurnItem;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ImageGenerationBeginEvent;
use codex_protocol::protocol::ImageGenerationEndEvent;
use codex_tools::ExtensionTurnItem;
use codex_tools::ToolCallSource as ExtensionToolCallSource;
use codex_utils_absolute_path::test_support::PathExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use codex_utils_path_uri::PathUri;
use core_test_support::responses::strip_response_item_id;
use core_test_support::responses::strip_response_item_ids;
use pretty_assertions::assert_eq;
use serde_json::json;
use tokio::sync::Mutex;

use super::CoreTurnItemEmitter;
use super::ExtensionToolAdapter;
use crate::session::step_context::StepContext;
use crate::tools::context::ToolCallSource;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::hook_names::HookToolName;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::PostToolUsePayload;
use crate::tools::registry::PreToolUsePayload;
use crate::turn_diff_tracker::TurnDiffTracker;

struct StubExtensionExecutor;

impl<'call> codex_extension_api::ToolExecutor<codex_tools::ToolCall<'call>>
    for StubExtensionExecutor
{
    fn tool_name(&self) -> codex_tools::ToolName {
        codex_tools::ToolName::plain("extension_echo")
    }

    fn spec(&self) -> codex_tools::ToolSpec {
        codex_tools::ToolSpec::Function(codex_tools::ResponsesApiTool {
            name: "extension_echo".to_string(),
            description: "Echoes arguments.".to_string(),
            strict: true,
            parameters: codex_tools::parse_tool_input_schema(&json!({
                "type": "object",
                "properties": {
                    "message": { "type": "string" },
                },
                "required": ["message"],
                "additionalProperties": false,
            }))
            .expect("extension schema should parse"),
            output_schema: None,
            defer_loading: None,
        })
    }

    fn handle<'a>(
        &'a self,
        _call: codex_tools::ToolCall<'call>,
    ) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(async {
            Ok(
                Box::new(codex_tools::JsonToolOutput::new(json!({ "ok": true })))
                    as Box<dyn codex_tools::ToolOutput>,
            )
        })
    }
}

struct CapturingExtensionExecutor {
    captured_call: Arc<Mutex<Option<codex_tools::ToolCall<'static>>>>,
    captured_sandbox_cwds: Arc<Mutex<Vec<Option<PathUri>>>>,
}

impl<'call> codex_extension_api::ToolExecutor<codex_tools::ToolCall<'call>>
    for CapturingExtensionExecutor
{
    fn tool_name(&self) -> codex_tools::ToolName {
        codex_tools::ToolName::plain("extension_echo")
    }

    fn spec(&self) -> codex_tools::ToolSpec {
        codex_tools::ToolSpec::Function(codex_tools::ResponsesApiTool {
            name: "extension_echo".to_string(),
            description: "Captures arguments.".to_string(),
            strict: false,
            parameters: codex_tools::JsonSchema::default(),
            output_schema: None,
            defer_loading: None,
        })
    }

    fn handle<'a>(
        &'a self,
        call: codex_tools::ToolCall<'call>,
    ) -> codex_tools::ToolExecutorFuture<'a>
    where
        'call: 'a,
    {
        Box::pin(self.handle_call(call))
    }
}

impl CapturingExtensionExecutor {
    async fn handle_call(
        &self,
        call: codex_tools::ToolCall<'_>,
    ) -> Result<Box<dyn codex_tools::ToolOutput>, codex_tools::FunctionCallError> {
        call.turn_item_emitter
            .emit_started(ExtensionTurnItem {
                item: ExtensionItem::WebSearch(WebSearchItem {
                    id: call.call_id.clone(),
                    query: String::new(),
                    action: None,
                    results: None,
                }),
                legacy_events: Vec::new(),
            })
            .await;
        // Record owned metadata only; the invocation lifetime belongs to this callback.
        *self.captured_sandbox_cwds.lock().await = call
            .environments
            .iter()
            .map(|environment| environment.file_system_sandbox_context.cwd.clone())
            .collect();
        let call = codex_tools::ToolCall {
            environments: Vec::new(),
            ..call
        };
        *self.captured_call.lock().await = Some(call);
        Ok(
            Box::new(codex_tools::JsonToolOutput::new(json!({ "ok": true })))
                as Box<dyn codex_tools::ToolOutput>,
        )
    }
}

#[test]
fn function_extensions_reject_custom_payloads() {
    let handler = ExtensionToolAdapter::new(Arc::new(StubExtensionExecutor));

    assert!(handler.matches_kind(&ToolPayload::Function {
        arguments: "{}".to_string(),
    }));
    assert!(!handler.matches_kind(&ToolPayload::Custom {
        input: "raw input".to_string(),
    }));
}

#[tokio::test]
async fn exposes_generic_hook_payloads() {
    let handler = ExtensionToolAdapter::new(Arc::new(StubExtensionExecutor));
    let (session, turn) = crate::session::tests::make_session_and_context().await;
    let turn = Arc::new(turn);
    let invocation = ToolInvocation {
        session: session.into(),
        step_context: StepContext::for_test(Arc::clone(&turn)),
        turn,
        cancellation_token: tokio_util::sync::CancellationToken::new(),
        tracker: Arc::new(tokio::sync::Mutex::new(TurnDiffTracker::new())),
        call_id: "call-extension".to_string(),
        tool_name: codex_tools::ToolName::plain("extension_echo"),
        source: ToolCallSource::Direct,
        payload: ToolPayload::Function {
            arguments: json!({ "message": "hello" }).to_string(),
        },
    };
    let output = codex_tools::JsonToolOutput::new(json!({ "ok": true }));

    assert_eq!(
        CoreToolRuntime::pre_tool_use_payload(&handler, &invocation),
        Some(PreToolUsePayload {
            tool_name: HookToolName::new("extension_echo"),
            tool_input: json!({ "message": "hello" }),
        })
    );
    assert_eq!(
        CoreToolRuntime::post_tool_use_payload(&handler, &invocation, &output),
        Some(PostToolUsePayload {
            tool_name: HookToolName::new("extension_echo"),
            tool_use_id: "call-extension".to_string(),
            tool_input: json!({ "message": "hello" }),
            tool_response: json!({ "ok": true }),
        })
    );
}

#[tokio::test]
async fn passes_turn_fields_and_scoped_turn_item_emitter_to_extension_call() {
    let captured_call = Arc::new(Mutex::new(None));
    let captured_sandbox_cwds = Arc::new(Mutex::new(Vec::new()));
    let handler = ExtensionToolAdapter::new(Arc::new(CapturingExtensionExecutor {
        captured_call: Arc::clone(&captured_call),
        captured_sandbox_cwds: Arc::clone(&captured_sandbox_cwds),
    }));
    let (session, turn, rx) = crate::session::tests::make_session_and_context_with_rx().await;
    let weak_session = Arc::downgrade(&session);
    let weak_turn = Arc::downgrade(&turn);
    let turn_id = turn.sub_id.clone();
    let model = turn.model_info().slug.clone();
    let truncation_policy = turn.model_info().truncation_policy.into();
    let expected_sandbox_cwds = turn
        .environments
        .turn_environments()
        .map(|environment| Some(environment.cwd().clone()))
        .collect::<Vec<_>>();
    let history_item = ResponseItem::Message {
        id: None,
        role: "user".to_string(),
        content: vec![ContentItem::InputText {
            text: "extension history".to_string(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    session
        .record_conversation_items(&turn, std::slice::from_ref(&history_item))
        .await;
    let expected_history_item = strip_response_item_id(
        session
            .clone_history()
            .await
            .raw_items()
            .next()
            .expect("history item")
            .clone(),
    );
    let raw_history_event = rx.recv().await.expect("history raw response item event");
    let EventMsg::RawResponseItem(raw_history_item) = raw_history_event.msg else {
        panic!("expected raw response item event");
    };
    assert_eq!(
        strip_response_item_id(raw_history_item.item),
        expected_history_item
    );
    let step_context = StepContext::for_test(Arc::clone(&turn));
    let invocation = ToolInvocation {
        session,
        step_context,
        turn,
        cancellation_token: tokio_util::sync::CancellationToken::new(),
        tracker: Arc::new(tokio::sync::Mutex::new(TurnDiffTracker::new())),
        call_id: "call-extension".to_string(),
        tool_name: codex_tools::ToolName::plain("extension_echo"),
        source: ToolCallSource::CodeMode {
            cell_id: "cell-1".to_string(),
            runtime_tool_call_id: "nested-call-1".to_string(),
        },
        payload: ToolPayload::Function {
            arguments: json!({ "message": "hello" }).to_string(),
        },
    };

    crate::tools::registry::ToolExecutor::handle(&handler, invocation)
        .await
        .expect("extension call should succeed");

    let captured_call = captured_call.lock().await.clone().expect("captured call");
    assert!(weak_session.upgrade().is_none());
    assert!(weak_turn.upgrade().is_none());
    assert_eq!(captured_call.turn_id, turn_id);
    assert_eq!(captured_call.call_id, "call-extension");
    assert_eq!(
        captured_call.tool_name,
        codex_tools::ToolName::plain("extension_echo")
    );
    assert_eq!(captured_call.model, model);
    assert_eq!(captured_call.truncation_policy, truncation_policy);
    assert_eq!(
        captured_call.source,
        ExtensionToolCallSource::CodeMode {
            cell_id: "cell-1".to_string(),
            runtime_tool_call_id: "nested-call-1".to_string(),
        }
    );
    assert_eq!(*captured_sandbox_cwds.lock().await, expected_sandbox_cwds);
    assert_eq!(
        strip_response_item_ids(captured_call.conversation_history.items()),
        vec![expected_history_item]
    );
    match captured_call.payload {
        ToolPayload::Function { arguments } => {
            assert_eq!(arguments, json!({ "message": "hello" }).to_string());
        }
        payload => panic!("expected function payload, got {payload:?}"),
    }

    let started = rx.recv().await.expect("item started event");
    let EventMsg::ItemStarted(started) = started.msg else {
        panic!("expected item started event");
    };
    let TurnItem::Extension(ExtensionItem::WebSearch(started_item)) = started.item else {
        panic!("expected extension web search item");
    };
    assert_eq!(
        started_item,
        WebSearchItem {
            id: "call-extension".to_string(),
            query: String::new(),
            action: None,
            results: None,
        }
    );
}

#[tokio::test]
async fn image_generation_publication_preserves_extension_saved_path() {
    let (session, turn, rx) = crate::session::tests::make_session_and_context_with_rx().await;
    let expected_path = test_path_buf("/tmp/extension-claimed.png").abs();
    let emitter = CoreTurnItemEmitter {
        session: Arc::downgrade(&session),
        turn: Arc::downgrade(&turn),
    };
    let expected_started_item = ExtensionItem::ImageGeneration(ImageGenerationItem {
        id: "call-image".to_string(),
        status: "in_progress".to_string(),
        revised_prompt: None,
        result: String::new(),
        transparent_background: None,
        failure: None,
        saved_path: None,
        imagegen_request_id: None,
    });
    let expected_completed_item = ExtensionItem::ImageGeneration(ImageGenerationItem {
        id: "call-image".to_string(),
        status: "completed".to_string(),
        revised_prompt: Some("A tiny blue square".to_string()),
        result: "cG5n".to_string(),
        transparent_background: Some(true),
        failure: None,
        saved_path: Some(expected_path.clone()),
        imagegen_request_id: None,
    });
    codex_tools::TurnItemEmitter::emit_started(
        &emitter,
        ExtensionTurnItem {
            item: expected_started_item.clone(),
            legacy_events: vec![EventMsg::ImageGenerationBegin(ImageGenerationBeginEvent {
                call_id: "call-image".to_string(),
            })],
        },
    )
    .await;
    codex_tools::TurnItemEmitter::emit_completed(
        &emitter,
        ExtensionTurnItem {
            item: expected_completed_item.clone(),
            legacy_events: vec![EventMsg::ImageGenerationEnd(ImageGenerationEndEvent {
                call_id: "call-image".to_string(),
                status: "completed".to_string(),
                revised_prompt: Some("A tiny blue square".to_string()),
                result: "cG5n".to_string(),
                transparent_background: Some(true),
                failure: None,
                saved_path: Some(expected_path.clone()),
            })],
        },
    )
    .await;

    let started = rx.recv().await.expect("item started event");
    let EventMsg::ItemStarted(started) = started.msg else {
        panic!("expected item started event");
    };
    let TurnItem::Extension(started_item) = started.item else {
        panic!("expected extension item");
    };
    let begin = rx.recv().await.expect("legacy image start event");
    assert!(matches!(begin.msg, EventMsg::ImageGenerationBegin(_)));
    let completed = rx.recv().await.expect("item completed event");
    let EventMsg::ItemCompleted(completed) = completed.msg else {
        panic!("expected item completed event");
    };
    let TurnItem::Extension(completed_item) = completed.item else {
        panic!("expected extension item");
    };
    let end = rx.recv().await.expect("legacy image end event");
    assert!(matches!(end.msg, EventMsg::ImageGenerationEnd(_)));

    assert_eq!(started_item, expected_started_item);
    assert_eq!(completed_item, expected_completed_item);
}
