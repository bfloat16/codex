use std::sync::Arc;

use codex_otel::HOOK_RUN_DURATION_METRIC;
use codex_otel::HOOK_RUN_METRIC;
use codex_otel::MetricsClient;
use codex_otel::MetricsConfig;
use codex_protocol::models::ContentItem;
use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookExecutionMode;
use codex_protocol::protocol::HookHandlerType;
use codex_protocol::protocol::HookRunStatus;
use codex_protocol::protocol::HookScope;
use codex_protocol::protocol::HookSource;
use opentelemetry_sdk::metrics::InMemoryMetricExporter;
use opentelemetry_sdk::metrics::data::AggregatedMetrics;
use opentelemetry_sdk::metrics::data::HistogramDataPoint;
use opentelemetry_sdk::metrics::data::MetricData;
use opentelemetry_sdk::metrics::data::SumDataPoint;
use pretty_assertions::assert_eq;

use super::additional_context_messages;
use super::emit_hook_completed_events;
use super::emit_hook_started_events;
use super::hook_run_analytics_payload;
use super::hook_run_metric_tags;
use crate::session::tests::make_session_and_context;
use crate::session::tests::make_session_and_context_with_rx;
use codex_protocol::protocol::HookCompletedEvent;
use codex_protocol::protocol::HookRunSummary;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;

#[test]
fn additional_context_messages_stay_separate_and_ordered() {
    let messages = additional_context_messages(vec![
        "first tide note".to_string(),
        "second tide note".to_string(),
    ]);

    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages
            .iter()
            .map(|message| match message {
                codex_protocol::models::ResponseItem::Message { role, content, .. } => {
                    let text = content
                        .iter()
                        .map(|item| match item {
                            ContentItem::InputText { text } => text.as_str(),
                            ContentItem::InputImage { .. }
                            | ContentItem::InputAudio { .. }
                            | ContentItem::OutputText { .. } => {
                                panic!("expected input text content, got {item:?}")
                            }
                        })
                        .collect::<String>();
                    (role.as_str(), text)
                }
                other => panic!("expected developer message, got {other:?}"),
            })
            .collect::<Vec<_>>(),
        vec![
            ("developer", "first tide note".to_string()),
            ("developer", "second tide note".to_string()),
        ],
    );
}

#[tokio::test]
async fn hook_lifecycle_notifications_hide_builtin_and_async_runs_but_preserve_metrics() {
    let metrics = MetricsClient::new(
        MetricsConfig::in_memory(
            "test",
            "codex-core",
            env!("CARGO_PKG_VERSION"),
            InMemoryMetricExporter::default(),
        )
        .with_runtime_reader(),
    )
    .expect("in-memory metrics client");
    let (session, mut turn_context, events) = make_session_and_context_with_rx().await;
    let turn_context_mut = Arc::get_mut(&mut turn_context).expect("single turn context ref");
    turn_context_mut.session_telemetry = turn_context_mut
        .session_telemetry
        .clone()
        .with_metrics(metrics.clone());
    let mut synchronous_run = sample_hook_run(HookRunStatus::Running, HookSource::User);
    synchronous_run.id = "synchronous-hook".to_string();
    let mut asynchronous_run = synchronous_run.clone();
    asynchronous_run.id = "asynchronous-hook".to_string();
    asynchronous_run.execution_mode = HookExecutionMode::Async;
    let mut builtin_run = synchronous_run.clone();
    builtin_run.id = "builtin-hook".to_string();
    builtin_run.builtin = true;
    builtin_run.source = HookSource::Plugin;
    builtin_run.handler_type = HookHandlerType::McpTool;

    emit_hook_started_events(
        &session,
        &turn_context,
        vec![
            builtin_run.clone(),
            asynchronous_run.clone(),
            synchronous_run.clone(),
        ],
    )
    .await;

    let started = events.try_recv().expect("synchronous hook should start");
    assert!(matches!(
        started.msg,
        codex_protocol::protocol::EventMsg::HookStarted(event)
            if event.run.id == synchronous_run.id
    ));
    assert!(events.try_recv().is_err());

    builtin_run.status = HookRunStatus::Completed;
    asynchronous_run.status = HookRunStatus::Completed;
    synchronous_run.status = HookRunStatus::Completed;
    emit_hook_completed_events(
        &session,
        &turn_context,
        vec![
            HookCompletedEvent {
                turn_id: Some(turn_context.sub_id.clone()),
                run: builtin_run,
            },
            HookCompletedEvent {
                turn_id: Some(turn_context.sub_id.clone()),
                run: asynchronous_run,
            },
            HookCompletedEvent {
                turn_id: Some(turn_context.sub_id.clone()),
                run: synchronous_run.clone(),
            },
        ],
    )
    .await;

    let completed = events.try_recv().expect("synchronous hook should complete");
    assert!(matches!(
        completed.msg,
        codex_protocol::protocol::EventMsg::HookCompleted(event)
            if event.run.id == synchronous_run.id
    ));
    assert!(events.try_recv().is_err());

    let snapshot = metrics.snapshot().expect("metrics snapshot");
    let counter = snapshot
        .scope_metrics()
        .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
        .find(|metric| metric.name() == HOOK_RUN_METRIC)
        .expect("hook run counter");
    let AggregatedMetrics::U64(MetricData::Sum(sum)) = counter.data() else {
        panic!("expected hook run counter");
    };
    assert_eq!(sum.data_points().map(SumDataPoint::value).sum::<u64>(), 3);

    let duration = snapshot
        .scope_metrics()
        .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
        .find(|metric| metric.name() == HOOK_RUN_DURATION_METRIC)
        .expect("hook run duration histogram");
    let AggregatedMetrics::F64(MetricData::Histogram(histogram)) = duration.data() else {
        panic!("expected hook run duration histogram");
    };
    assert_eq!(
        histogram
            .data_points()
            .map(HistogramDataPoint::sum)
            .sum::<f64>(),
        81.0,
    );
}

#[tokio::test]
async fn hook_run_analytics_payload_uses_completed_turn_id() {
    let (_session, turn_context) = make_session_and_context().await;
    let completed = HookCompletedEvent {
        turn_id: Some("turn-from-hook".to_string()),
        run: sample_hook_run(HookRunStatus::Blocked, HookSource::Project),
    };

    let (tracking, hook) =
        hook_run_analytics_payload("thread-123".to_string(), &turn_context, &completed);

    assert_eq!(tracking.thread_id, "thread-123");
    assert_eq!(tracking.turn_id, "turn-from-hook");
    assert_eq!(tracking.model_slug, turn_context.model_info().slug);
    assert_eq!(hook.event_name, HookEventName::Stop);
    assert_eq!(hook.handler_type, HookHandlerType::Command);
    assert_eq!(hook.execution_mode, HookExecutionMode::Sync);
    assert_eq!(hook.hook_source, HookSource::Project);
    assert_eq!(hook.status, HookRunStatus::Blocked);
}

#[tokio::test]
async fn hook_run_analytics_payload_falls_back_to_turn_context_id() {
    let (_session, turn_context) = make_session_and_context().await;
    let mut run = sample_hook_run(HookRunStatus::Failed, HookSource::Unknown);
    run.handler_type = HookHandlerType::Prompt;
    run.execution_mode = HookExecutionMode::Async;
    let completed = HookCompletedEvent { turn_id: None, run };

    let (tracking, hook) =
        hook_run_analytics_payload("thread-123".to_string(), &turn_context, &completed);

    assert_eq!(tracking.turn_id, turn_context.sub_id);
    assert_eq!(hook.handler_type, HookHandlerType::Prompt);
    assert_eq!(hook.execution_mode, HookExecutionMode::Async);
    assert_eq!(hook.hook_source, HookSource::Unknown);
    assert_eq!(hook.status, HookRunStatus::Failed);
}

#[test]
fn hook_run_metric_tags_match_analytics_shape() {
    let mut run = sample_hook_run(HookRunStatus::Blocked, HookSource::Project);
    run.handler_type = HookHandlerType::McpTool;

    assert_eq!(
        hook_run_metric_tags(&run),
        [
            ("hook_name", "Stop"),
            ("source", "project"),
            ("status", "blocked"),
            ("handler_type", "mcp_tool"),
            ("execution_mode", "sync"),
        ]
    );

    let cloud_requirements = sample_hook_run(HookRunStatus::Blocked, HookSource::CloudRequirements);

    assert_eq!(
        hook_run_metric_tags(&cloud_requirements),
        [
            ("hook_name", "Stop"),
            ("source", "cloud_requirements"),
            ("status", "blocked"),
            ("handler_type", "command"),
            ("execution_mode", "sync"),
        ]
    );
}

#[test]
fn hook_run_metric_tags_include_expanded_hook_sources() {
    let mut run = sample_hook_run(HookRunStatus::Completed, HookSource::LegacyManagedConfigMdm);
    run.execution_mode = HookExecutionMode::Async;

    assert_eq!(
        hook_run_metric_tags(&run),
        [
            ("hook_name", "Stop"),
            ("source", "legacy_managed_config_mdm"),
            ("status", "completed"),
            ("handler_type", "command"),
            ("execution_mode", "async"),
        ]
    );
}

fn sample_hook_run(status: HookRunStatus, source: HookSource) -> HookRunSummary {
    HookRunSummary {
        id: "stop:0:/tmp/hooks.json".to_string(),
        event_name: HookEventName::Stop,
        handler_type: HookHandlerType::Command,
        execution_mode: HookExecutionMode::Sync,
        builtin: false,
        scope: HookScope::Turn,
        source_path: test_path_buf("/tmp/hooks.json").abs(),
        source,
        display_order: 0,
        status,
        status_message: None,
        started_at: 10,
        completed_at: Some(37),
        duration_ms: Some(27),
        entries: Vec::new(),
    }
}
