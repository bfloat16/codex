use super::*;
use std::time::Duration;

use crate::session::step_context::StepContext;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use crate::tools::registry::ToolRegistry;
use crate::tools::router::ToolRouter;
use crate::turn_diff_tracker::TurnDiffTracker;
use codex_extension_api::ToolCallOutcome;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::openai_models::ToolMode;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;
use tokio::sync::oneshot;
use tracing_test::internal::MockWriter;

#[tokio::test]
async fn serialization_barrier_waits_for_tools_and_blocks_new_admission() {
    let tracker = Arc::new(ToolExecutionTracker::default());
    let active_tool = tracker.reserve().admit().await;
    let serialization_tracker = Arc::clone(&tracker);
    let (serialization_tx, mut serialization_rx) = oneshot::channel();
    let serialization_task = tokio::spawn(async move {
        let guard = serialization_tracker.block_for_serialization().await;
        let _ = serialization_tx.send(());
        guard
    });

    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut serialization_rx)
            .await
            .is_err()
    );
    drop(active_tool);
    serialization_rx
        .await
        .expect("serialization should start after active tools finish");
    let serialization_guard = serialization_task
        .await
        .expect("serialization task should join");

    let next_tool_tracker = Arc::clone(&tracker);
    let (tool_tx, mut tool_rx) = oneshot::channel();
    let next_tool_task = tokio::spawn(async move {
        let guard = next_tool_tracker.reserve().admit().await;
        let _ = tool_tx.send(());
        guard
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(20), &mut tool_rx)
            .await
            .is_err()
    );
    drop(serialization_guard);
    tool_rx
        .await
        .expect("tool should start after serialization finishes");
    drop(next_tool_task.await.expect("tool task should join"));
}

#[test]
fn tool_call_timing_guard_ignores_code_mode_source() {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        let call = ToolCall {
            tool_name: codex_tools::ToolName::plain("test_tool"),
            call_id: "call-1".to_string(),
            payload: ToolPayload::Function {
                arguments: "{}".to_string(),
            },
            encrypted_function_args: None,
        };
        let direct_guard = ToolCallTimingGuard::capture(
            Instant::now(),
            &"conversation-id",
            "turn-id",
            &call,
            &ToolCallSource::Direct,
        );
        assert!(
            direct_guard.is_some(),
            "direct tool calls should create a timing guard"
        );
        drop(direct_guard);

        let code_mode_guard = ToolCallTimingGuard::capture(
            Instant::now(),
            &"conversation-id",
            "turn-id",
            &call,
            &ToolCallSource::CodeMode {
                cell_id: "cell-1".to_string(),
                runtime_tool_call_id: "runtime-call-1".to_string(),
            },
        );
        assert!(
            code_mode_guard.is_none(),
            "nested code-mode calls should not create overlapping timing events"
        );
    });
}

#[tokio::test]
async fn cancellation_before_dispatch_admission_logs_dispatch_only_timing() -> anyhow::Result<()> {
    let (session, turn_context) = crate::session::tests::make_session_and_context().await;
    let session = Arc::new(session);
    let turn_context = Arc::new(turn_context);
    let tool_name = codex_tools::ToolName::plain("test_tool");
    let handler = Arc::new(ImmediateHandler {
        tool_name: tool_name.clone(),
    }) as Arc<dyn CoreToolRuntime>;
    let step_context = StepContext::for_test(Arc::clone(&turn_context));
    let router = Arc::new(ToolRouter::from_parts(
        ToolRegistry::from_tools([handler]),
        Vec::new(),
        ToolMode::Direct,
        /*tool_namespaces_info*/ None,
        &[],
    ));
    let step_context = step_context.with_tool_router_for_test(router);
    let tracker = Arc::new(tokio::sync::Mutex::new(TurnDiffTracker::new()));
    let runtime = ToolCallRuntime::new(session, step_context, tracker);
    let execution_gate = Arc::clone(&runtime.parallel_execution);
    let execution_gate_guard = execution_gate
        .try_write_owned()
        .expect("execution gate should be available before dispatch starts");
    let (release_execution_gate_tx, release_execution_gate_rx) = std::sync::mpsc::channel();
    let execution_gate_task = tokio::task::spawn_blocking(move || {
        let _execution_gate_guard = execution_gate_guard;
        release_execution_gate_rx
            .recv()
            .expect("test should release the execution gate");
    });

    let buffer: &'static std::sync::Mutex<Vec<u8>> =
        Box::leak(Box::new(std::sync::Mutex::new(Vec::new())));
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(MockWriter::new(buffer))
        .finish();
    let _subscriber_guard = tracing::subscriber::set_default(subscriber);

    let cancellation_token = CancellationToken::new();
    let call = ToolCall {
        tool_name,
        call_id: "call-1".to_string(),
        payload: ToolPayload::Function {
            arguments: "{}".to_string(),
        },
        encrypted_function_args: None,
    };
    let response_task = tokio::spawn(runtime.handle_tool_call(call, cancellation_token.clone()));
    cancellation_token.cancel();
    tokio::time::timeout(Duration::from_secs(1), response_task)
        .await
        .expect("timed out waiting for cancelled tool response")
        .expect("cancelled tool response task should join")
        .expect("cancelled tool call should produce a response");

    let logs = String::from_utf8(
        buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
    )?;
    let timing_events = logs
        .lines()
        .filter(|line| line.contains("event.name=\"codex.tool_call\""))
        .collect::<Vec<_>>();
    assert_eq!(
        timing_events.len(),
        1,
        "cancelled tool call should emit exactly one timing event; logs:\n{logs}"
    );
    let timing_event = timing_events[0];
    assert!(
        timing_event.contains("execution_started=false"),
        "tool cancelled before admission should not report execution started: {timing_event}"
    );
    assert!(
        timing_event.contains("handler_duration_ms=0"),
        "tool cancelled before admission should report zero handler duration: {timing_event}"
    );
    let duration_field = |name: &str| {
        timing_event.split_whitespace().find_map(|field| {
            field
                .strip_prefix(&format!("{name}="))
                .and_then(|value| value.parse::<u64>().ok())
        })
    };
    let dispatch_duration_ms = duration_field("dispatch_duration_ms")
        .expect("timing event should include dispatch_duration_ms");
    let total_duration_ms =
        duration_field("total_duration_ms").expect("timing event should include total_duration_ms");
    assert_eq!(
        dispatch_duration_ms, total_duration_ms,
        "tool cancelled before admission should attribute all elapsed time to dispatch: {timing_event}"
    );
    release_execution_gate_tx
        .send(())
        .expect("execution gate task should remain available");
    execution_gate_task
        .await
        .expect("execution gate task should join");

    Ok(())
}

struct ImmediateHandler {
    tool_name: codex_tools::ToolName,
}

impl ToolExecutor<ToolInvocation> for ImmediateHandler {
    fn tool_name(&self) -> codex_tools::ToolName {
        self.tool_name.clone()
    }

    fn spec(&self) -> codex_tools::ToolSpec {
        codex_tools::ToolSpec::Function(codex_tools::ResponsesApiTool {
            name: self.tool_name.name.clone(),
            description: "Immediate test tool.".to_string(),
            strict: false,
            defer_loading: None,
            parameters: codex_tools::JsonSchema::default(),
            output_schema: None,
        })
    }

    fn handle<'a>(&'a self, _invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async {
            Ok(
                Box::new(FunctionToolOutput::from_text("ok".to_string(), Some(true)))
                    as Box<dyn crate::tools::context::ToolOutput>,
            )
        })
    }
}

impl CoreToolRuntime for ImmediateHandler {}

struct BlockingFinishContributor {
    records: Arc<std::sync::Mutex<Vec<ToolCallOutcome>>>,
    finish_started: std::sync::Mutex<Option<oneshot::Sender<()>>>,
    allow_finish: Arc<Notify>,
}

impl codex_extension_api::ToolLifecycleContributor for BlockingFinishContributor {
    fn on_tool_finish<'a>(
        &'a self,
        input: codex_extension_api::ToolFinishInput<'a>,
    ) -> codex_extension_api::ToolLifecycleFuture<'a> {
        let records = Arc::clone(&self.records);
        let allow_finish = Arc::clone(&self.allow_finish);
        let finish_started = self
            .finish_started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let outcome = input.outcome;
        Box::pin(async move {
            if let Some(finish_started) = finish_started {
                let _ = finish_started.send(());
            }
            allow_finish.notified().await;
            records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(outcome);
        })
    }
}

#[tokio::test]
async fn cancellation_after_handler_finishes_preserves_completed_lifecycle() -> anyhow::Result<()> {
    let (mut session, turn_context) = crate::session::tests::make_session_and_context().await;
    let records = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (finish_started_tx, finish_started_rx) = oneshot::channel();
    let allow_finish = Arc::new(Notify::new());
    let mut builder = codex_extension_api::ExtensionRegistryBuilder::<crate::config::Config>::new();
    builder.tool_lifecycle_contributor(Arc::new(BlockingFinishContributor {
        records: Arc::clone(&records),
        finish_started: std::sync::Mutex::new(Some(finish_started_tx)),
        allow_finish: Arc::clone(&allow_finish),
    }));
    session.services.extensions = Arc::new(builder.build());

    let session = Arc::new(session);
    let turn_context = Arc::new(turn_context);
    let tool_name = codex_tools::ToolName::plain("test_tool");
    let handler = Arc::new(ImmediateHandler {
        tool_name: tool_name.clone(),
    }) as Arc<dyn CoreToolRuntime>;
    let step_context = StepContext::for_test(Arc::clone(&turn_context));
    let router = Arc::new(ToolRouter::from_parts(
        ToolRegistry::from_tools([handler]),
        Vec::new(),
        ToolMode::Direct,
        /*tool_namespaces_info*/ None,
        &[],
    ));
    let step_context = step_context.with_tool_router_for_test(router);
    let tracker = Arc::new(tokio::sync::Mutex::new(TurnDiffTracker::new()));
    let runtime = ToolCallRuntime::new(session, step_context, tracker);
    let cancellation_token = CancellationToken::new();
    let call = ToolCall {
        tool_name,
        call_id: "call-1".to_string(),
        payload: ToolPayload::Function {
            arguments: "{}".to_string(),
        },
        encrypted_function_args: None,
    };

    let response_task = tokio::spawn(runtime.handle_tool_call(call, cancellation_token.clone()));
    tokio::time::timeout(Duration::from_secs(1), finish_started_rx)
        .await
        .expect("timed out waiting for lifecycle notification to start")
        .expect("lifecycle notification should start");
    cancellation_token.cancel();
    tokio::time::sleep(Duration::from_millis(10)).await;
    allow_finish.notify_waiters();

    let response = tokio::time::timeout(Duration::from_secs(1), response_task)
        .await
        .expect("timed out waiting for tool response")
        .expect("tool response task should join")?;
    let expected_response = ResponseInputItem::FunctionCallOutput {
        call_id: "call-1".to_string(),
        output: FunctionCallOutputPayload {
            body: FunctionCallOutputBody::Text("ok".to_string()),
            success: Some(true),
        },
    };
    assert_eq!(
        ResponseItemEnvelope::new(expected_response.into()),
        response
    );

    let actual = records
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drain(..)
        .collect::<Vec<_>>();
    assert_eq!(vec![ToolCallOutcome::Completed { success: true }], actual);

    Ok(())
}
