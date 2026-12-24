use super::*;
use pretty_assertions::assert_eq;

fn populated_state() -> (AgentNavigationState, ThreadId, ThreadId, ThreadId) {
    let mut state = AgentNavigationState::default();
    let main_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000101").expect("valid thread");
    let first_agent_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000102").expect("valid thread");
    let second_agent_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000103").expect("valid thread");

    state.upsert(
        main_thread_id,
        /*agent_nickname*/ None,
        /*agent_role*/ None,
        /*is_closed*/ false,
    );
    state.upsert(
        first_agent_id,
        Some("Robie".to_string()),
        Some("explorer".to_string()),
        /*is_closed*/ false,
    );
    state.upsert(
        second_agent_id,
        Some("Bob".to_string()),
        Some("worker".to_string()),
        /*is_closed*/ false,
    );

    (state, main_thread_id, first_agent_id, second_agent_id)
}

#[test]
fn upsert_preserves_first_seen_order() {
    let (mut state, main_thread_id, first_agent_id, second_agent_id) = populated_state();

    state.upsert(
        first_agent_id,
        Some("Robie".to_string()),
        Some("worker".to_string()),
        /*is_closed*/ true,
    );

    assert_eq!(
        state.ordered_thread_ids(),
        vec![main_thread_id, first_agent_id, second_agent_id]
    );
}

#[test]
fn parent_owned_state_is_removed_with_thread_metadata() {
    let (mut state, _main_thread_id, first_agent_id, second_agent_id) = populated_state();

    state.mark_parent_owned(first_agent_id);
    assert!(state.is_parent_owned(first_agent_id));
    state.remove(first_agent_id);
    assert!(!state.is_parent_owned(first_agent_id));

    state.mark_parent_owned(second_agent_id);
    state.clear();
    assert!(!state.is_parent_owned(second_agent_id));
}

#[test]
fn picker_refresh_rejects_responses_from_before_clear() {
    let mut state = AgentNavigationState::default();
    let thread_id = ThreadId::new();
    let stale_request = state
        .begin_picker_refresh(thread_id)
        .expect("first picker refresh");

    assert_eq!(state.begin_picker_refresh(thread_id), None);
    state.clear();
    let current_request = state
        .begin_picker_refresh(thread_id)
        .expect("refresh after session reset");

    assert!(!state.finish_picker_refresh(thread_id, stale_request));
    assert!(state.finish_picker_refresh(thread_id, current_request));
}

#[test]
fn adjacent_thread_id_wraps_in_spawn_order() {
    let (state, main_thread_id, first_agent_id, second_agent_id) = populated_state();

    assert_eq!(
        state.adjacent_thread_id(Some(second_agent_id), AgentNavigationDirection::Next),
        Some(main_thread_id)
    );
    assert_eq!(
        state.adjacent_thread_id(Some(second_agent_id), AgentNavigationDirection::Previous),
        Some(first_agent_id)
    );
    assert_eq!(
        state.adjacent_thread_id(Some(main_thread_id), AgentNavigationDirection::Previous),
        Some(second_agent_id)
    );
}

#[test]
fn picker_subtitle_mentions_shortcuts() {
    let previous: Span<'static> = previous_agent_shortcut().into();
    let next: Span<'static> = next_agent_shortcut().into();
    let subtitle = AgentNavigationState::picker_subtitle();

    assert!(subtitle.contains(previous.content.as_ref()));
    assert!(subtitle.contains(next.content.as_ref()));
}

#[test]
fn active_agent_label_tracks_current_thread() {
    let (state, main_thread_id, first_agent_id, _) = populated_state();

    assert_eq!(
        state.active_agent_label(Some(first_agent_id), Some(main_thread_id)),
        Some("Robie [explorer]".to_string())
    );
    assert_eq!(
        state.active_agent_label(Some(main_thread_id), Some(main_thread_id)),
        Some("Main [default]".to_string())
    );
}
