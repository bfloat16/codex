use super::*;
use crate::metrics::API_CALL_COUNT_METRIC;
use crate::metrics::API_CALL_DURATION_METRIC;
use crate::metrics::EXEC_SERVER_CLIENT_REQUEST_COUNT_METRIC;
use crate::metrics::MetricsExporter;
use crate::metrics::RESPONSES_API_ENGINE_IAPI_TTFT_DURATION_METRIC;
use crate::metrics::RESPONSES_API_ENGINE_SERVICE_TBT_DURATION_METRIC;
use crate::metrics::RESPONSES_API_ENGINE_SERVICE_TTFT_DURATION_METRIC;
use crate::metrics::TOOL_CALL_COUNT_METRIC;
use crate::metrics::TOOL_CALL_DURATION_METRIC;
use crate::metrics::TURN_COST_MICROUSD_METRIC;
use crate::metrics::TURN_TOKEN_USAGE_METRIC;
use opentelemetry_sdk::metrics::InMemoryMetricExporter;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

#[test]
fn resource_attributes_include_host_name_when_present() {
    let attrs = resource_attributes(
        &test_otel_settings(),
        Some("opentelemetry-test"),
        ResourceKind::Logs,
    );

    let host_name = attrs
        .iter()
        .find(|kv| kv.key.as_str() == HOST_NAME_ATTRIBUTE)
        .map(|kv| kv.value.as_str().to_string());

    assert_eq!(host_name, Some("opentelemetry-test".to_string()));
}

#[test]
fn resource_attributes_omit_host_name_when_missing_or_empty() {
    let missing = resource_attributes(
        &test_otel_settings(),
        /*host_name*/ None,
        ResourceKind::Logs,
    );
    let empty = resource_attributes(&test_otel_settings(), Some("   "), ResourceKind::Logs);
    let trace_attrs = resource_attributes(
        &test_otel_settings(),
        Some("opentelemetry-test"),
        ResourceKind::Traces,
    );

    assert!(
        !missing
            .iter()
            .any(|kv| kv.key.as_str() == HOST_NAME_ATTRIBUTE)
    );
    assert!(
        !empty
            .iter()
            .any(|kv| kv.key.as_str() == HOST_NAME_ATTRIBUTE)
    );
    assert!(
        !trace_attrs
            .iter()
            .any(|kv| kv.key.as_str() == HOST_NAME_ATTRIBUTE)
    );
}

#[test]
fn log_export_target_excludes_trace_safe_events() {
    assert!(is_log_export_target("codex_otel.log_only"));
    assert!(is_log_export_target("codex_otel.network_proxy"));
    assert!(!is_log_export_target("codex_otel.trace_safe"));
    assert!(!is_log_export_target("codex_otel.trace_safe.debug"));
}

#[test]
fn trace_export_target_only_includes_trace_safe_prefix() {
    assert!(is_trace_safe_target("codex_otel.trace_safe"));
    assert!(is_trace_safe_target("codex_otel.trace_safe.summary"));
    assert!(!is_trace_safe_target("codex_otel.log_only"));
    assert!(!is_trace_safe_target("codex_otel.network_proxy"));
}

#[test]
fn cached_global_metrics_follow_reinstalled_provider() -> Result<(), Box<dyn Error>> {
    let initial = crate::metrics::install_global(MetricsClient::new(MetricsConfig::in_memory(
        "test",
        "codex-test",
        env!("CARGO_PKG_VERSION"),
        InMemoryMetricExporter::default(),
    ))?);
    let cached = crate::metrics::global().expect("initial global metrics client");

    let exporter = InMemoryMetricExporter::default();
    let replacement =
        crate::metrics::install_global(MetricsClient::new(MetricsConfig::in_memory(
            "test",
            "codex-test",
            env!("CARGO_PKG_VERSION"),
            exporter.clone(),
        ))?);
    cached.counter("codex.after_transition", /*inc*/ 1, &[])?;
    initial.shutdown()?;
    replacement.shutdown()?;

    let exported_metrics = exporter.get_finished_metrics()?;
    let mut names: Vec<_> = exported_metrics
        .iter()
        .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
        .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
        .map(opentelemetry_sdk::metrics::data::Metric::name)
        .collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names, vec!["codex.after_transition"]);

    Ok(())
}

#[test]
fn statsig_disabled_metrics_are_not_exported() -> Result<(), Box<dyn Error>> {
    let exporter = InMemoryMetricExporter::default();
    let mut config = MetricsConfig::otlp(
        "test",
        "codex-cli",
        env!("CARGO_PKG_VERSION"),
        OtelExporter::Statsig,
    );
    config.exporter = MetricsExporter::InMemory(exporter.clone());
    let metrics = MetricsClient::new(config)?;

    metrics.counter(API_CALL_COUNT_METRIC, /*inc*/ 1, &[])?;
    metrics.record_duration(API_CALL_DURATION_METRIC, Duration::from_millis(100), &[])?;
    metrics.counter_with_description(
        EXEC_SERVER_CLIENT_REQUEST_COUNT_METRIC,
        "Client-side exec-server RPC attempts.",
        /*inc*/ 1,
        &[("method", "fs/readFile")],
    )?;
    metrics.counter("codex.conversation.turn.count", /*inc*/ 1, &[])?;
    metrics.record_duration(
        RESPONSES_API_ENGINE_IAPI_TTFT_DURATION_METRIC,
        Duration::from_millis(100),
        &[],
    )?;
    metrics.record_duration(
        RESPONSES_API_ENGINE_SERVICE_TBT_DURATION_METRIC,
        Duration::from_millis(100),
        &[],
    )?;
    metrics.record_duration(
        RESPONSES_API_ENGINE_SERVICE_TTFT_DURATION_METRIC,
        Duration::from_millis(100),
        &[],
    )?;
    metrics.counter(TOOL_CALL_COUNT_METRIC, /*inc*/ 1, &[])?;
    metrics.record_duration(TOOL_CALL_DURATION_METRIC, Duration::from_millis(25), &[])?;
    metrics.counter(TURN_COST_MICROUSD_METRIC, /*inc*/ 1, &[])?;
    metrics.histogram(TURN_TOKEN_USAGE_METRIC, /*value*/ 100, &[])?;
    metrics.counter("codex.turns", /*inc*/ 1, &[])?;
    metrics.shutdown()?;

    let exported_metrics = exporter.get_finished_metrics()?;
    let mut names: Vec<_> = exported_metrics
        .iter()
        .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
        .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
        .map(opentelemetry_sdk::metrics::data::Metric::name)
        .collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names, vec!["codex.turns"]);

    Ok(())
}

fn test_otel_settings() -> OtelSettings {
    OtelSettings {
        environment: "test".to_string(),
        service_name: "codex-test".to_string(),
        service_version: "0.0.0".to_string(),
        codex_home: PathBuf::from("."),
        exporter: OtelExporter::None,
        trace_exporter: OtelExporter::None,
        metrics_exporter: OtelExporter::None,
        runtime_metrics: false,
        span_attributes: BTreeMap::new(),
        tracestate: BTreeMap::new(),
    }
}
