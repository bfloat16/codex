use super::*;
use codex_protocol::ThreadId;
use pretty_assertions::assert_eq;
use uuid::Uuid;

#[test]
fn compute_source_filters_defaults_to_interactive_sources() {
    let (allowed_sources, filter) = compute_source_filters(/*source_kinds*/ None);

    assert_eq!(allowed_sources, INTERACTIVE_SESSION_SOURCES.to_vec());
    assert_eq!(filter, None);
}

#[test]
fn compute_source_filters_empty_means_interactive_sources() {
    let (allowed_sources, filter) = compute_source_filters(Some(Vec::new()));

    assert_eq!(allowed_sources, INTERACTIVE_SESSION_SOURCES.to_vec());
    assert_eq!(filter, None);
}

#[test]
fn compute_source_filters_interactive_only_skips_post_filtering() {
    let source_kinds = vec![ThreadSourceKind::Cli, ThreadSourceKind::VsCode];
    let (allowed_sources, filter) = compute_source_filters(Some(source_kinds.clone()));

    assert_eq!(
        allowed_sources,
        vec![CoreSessionSource::Cli, CoreSessionSource::VSCode]
    );
    assert_eq!(filter, Some(source_kinds));
}

#[test]
fn compute_source_filters_subagent_variant_requires_post_filtering() {
    let source_kinds = vec![ThreadSourceKind::SubAgentReview];
    let (allowed_sources, filter) = compute_source_filters(Some(source_kinds.clone()));

    assert_eq!(allowed_sources, Vec::new());
    assert_eq!(filter, Some(source_kinds));
}

#[test]
fn source_kind_matches_distinguishes_subagent_variants() {
    let parent_thread_id =
        ThreadId::from_string(&Uuid::new_v4().to_string()).expect("valid thread id");
    let review = CoreSessionSource::SubAgent(CoreSubAgentSource::Review);
    let spawn = CoreSessionSource::SubAgent(CoreSubAgentSource::ThreadSpawn {
        parent_thread_id,
        depth: 1,
        agent_path: None,
        agent_nickname: None,
        agent_role: None,
    });

    assert!(source_kind_matches(
        &review,
        &[ThreadSourceKind::SubAgentReview]
    ));
    assert!(!source_kind_matches(
        &review,
        &[ThreadSourceKind::SubAgentThreadSpawn]
    ));
    assert!(source_kind_matches(
        &spawn,
        &[ThreadSourceKind::SubAgentThreadSpawn]
    ));
    assert!(!source_kind_matches(
        &spawn,
        &[ThreadSourceKind::SubAgentReview]
    ));
}
