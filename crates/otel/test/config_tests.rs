use super::OtelExporter;
use super::resolve_exporter;

#[test]
fn statsig_default_metrics_exporter_is_disabled_in_debug_builds() {
    assert!(matches!(
        resolve_exporter(&OtelExporter::Statsig),
        OtelExporter::None
    ));
}
