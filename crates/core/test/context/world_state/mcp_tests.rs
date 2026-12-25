use super::McpState;
use crate::context::world_state::PreviousSectionState;
use crate::context::world_state::WorldStateSection;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

fn state_with(
    instructions: impl IntoIterator<Item = (&'static str, &'static str)>,
    connecting: impl IntoIterator<Item = &'static str>,
    auth_required: impl IntoIterator<Item = &'static str>,
) -> McpState {
    McpState {
        instructions: instructions
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        connecting: connecting.into_iter().map(str::to_string).collect(),
        auth_required: auth_required.into_iter().map(str::to_string).collect(),
    }
}

#[test]
fn empty_state_produces_no_fragment_and_does_not_persist() {
    let state = McpState::default();
    assert!(!state.should_persist());
    assert!(state.render_diff(PreviousSectionState::Absent).is_none());
}

#[test]
fn announces_instructions_incrementally_and_retracts_disconnected_servers() {
    let initial = state_with(
        [("github", "Use PR tools carefully.")],
        std::iter::empty(),
        std::iter::empty(),
    );
    let initial_rendered = initial
        .render_diff(PreviousSectionState::Absent)
        .expect("initial instructions should render")
        .render();
    assert!(initial_rendered.contains("# MCP Server Instructions"));
    assert!(initial_rendered.contains("## github\nUse PR tools carefully."));

    let initial_snapshot = initial.snapshot();
    assert!(
        initial
            .render_diff(PreviousSectionState::Known(&initial_snapshot))
            .is_none(),
        "unchanged MCP instructions must not emit a duplicate fragment"
    );

    let after_swap = state_with(
        [("slack", "Summarize threads before posting.")],
        std::iter::empty(),
        std::iter::empty(),
    );
    let diff = after_swap
        .render_diff(PreviousSectionState::Known(&initial_snapshot))
        .expect("swap should emit add + disconnect retraction")
        .render();
    assert!(diff.contains("## slack\nSummarize threads before posting."));
    assert!(diff.contains("The following MCP servers have disconnected."));
    assert!(diff.contains("- github\n"));
}

#[test]
fn surfaces_connecting_and_auth_required_states_and_clears_quietly_when_resolved() {
    let pending = state_with(std::iter::empty(), ["slow_mcp"], ["oauth_mcp"]);
    let rendered = pending
        .render_diff(PreviousSectionState::Absent)
        .expect("pending + auth_required should render")
        .render();
    assert!(rendered.contains("MCP servers currently connecting"));
    assert!(rendered.contains("- slow_mcp\n"));
    assert!(rendered.contains("MCP servers requiring authentication"));
    assert!(rendered.contains("- oauth_mcp\n"));

    let pending_snapshot = pending.snapshot();
    let resolved = state_with(std::iter::empty(), std::iter::empty(), std::iter::empty());
    assert!(
        resolved
            .render_diff(PreviousSectionState::Known(&pending_snapshot))
            .is_none(),
        "clearing connecting/auth_required without instruction removals should not emit noise"
    );
}

#[test]
fn hard_caps_rendered_mcp_fragment_size() {
    let long_instructions = "x".repeat(4000);
    let mut instructions = BTreeMap::new();
    for idx in 0..12 {
        instructions.insert(format!("server_{idx:02}"), long_instructions.clone());
    }
    let state = McpState {
        instructions,
        connecting: Vec::new(),
        auth_required: Vec::new(),
    };
    let rendered = state
        .render_diff(PreviousSectionState::Absent)
        .expect("large instructions should render bounded fragment")
        .render();
    assert!(rendered.len() <= 4 * 1024);
    assert!(rendered.contains("additional entries omitted."));
    assert_eq!(state.connecting.len(), 0);
}
