//! Covers effort selection, catalog overrides, and persistent-context transitions.

use super::*;
use crate::context::world_state::WorldState;
use pretty_assertions::assert_eq;

#[test]
fn persistent_instructions_follow_effort_and_catalog_updates_without_duplicates() {
    let mut history = Vec::new();
    let mut previous = None;
    let persistent = Some(ReasoningEffort::Persistent);
    let medium = Some(ReasoningEffort::Medium);
    let replacement = format!("{REPLACEMENT_NOTICE}\n\nupdated instructions");

    for (effort, instructions, expected) in [
        (None, None, None),
        (
            persistent.clone(),
            Some("instructions"),
            Some("instructions"),
        ),
        (persistent.clone(), Some("instructions"), None),
        (
            persistent.clone(),
            Some("updated instructions"),
            Some(replacement.as_str()),
        ),
        (persistent.clone(), Some(""), Some(REMOVAL_NOTICE)),
        (persistent.clone(), Some(""), None),
        (persistent, Some("instructions"), Some("instructions")),
        (medium.clone(), None, Some(REMOVAL_NOTICE)),
        (medium, None, None),
    ] {
        let mut world_state = WorldState::default();
        world_state.add_section(PersistentModeState::new(
            effort.as_ref(),
            instructions,
            /*send_user_message_async_available*/ false,
        ));
        let updates = world_state
            .render_history_diff(previous.as_ref(), &history)
            .into_iter()
            .map(ContextualUserFragment::into_boxed_response_item)
            .collect::<Vec<_>>();
        assert_eq!(
            updates,
            expected
                .map(|instructions| {
                    ContextualUserFragment::into(PersistentModeState {
                        instructions: instructions.to_string(),
                    })
                })
                .into_iter()
                .collect::<Vec<_>>()
        );
        history.extend(updates);
        previous = Some(world_state.snapshot());
    }
}

#[test]
fn retained_persistent_instructions_are_replaced_or_retired_without_a_snapshot() {
    let retained = ContextualUserFragment::into(PersistentModeState {
        instructions: "previous instructions".to_string(),
    });
    for (effort, expected) in [
        (
            ReasoningEffort::Persistent,
            format!("{REPLACEMENT_NOTICE}\n\ncurrent instructions"),
        ),
        (ReasoningEffort::Medium, REMOVAL_NOTICE.to_string()),
    ] {
        let mut world_state = WorldState::default();
        world_state.add_section(PersistentModeState::new(
            Some(&effort),
            Some("current instructions"),
            /*send_user_message_async_available*/ false,
        ));
        assert_eq!(
            world_state
                .render_history_diff(/*previous*/ None, std::slice::from_ref(&retained))
                .into_iter()
                .map(ContextualUserFragment::into_boxed_response_item)
                .collect::<Vec<_>>(),
            vec![ContextualUserFragment::into(PersistentModeState {
                instructions: expected,
            })]
        );
    }
}

#[test]
fn persistent_turn_budget_tracks_new_turns_renewals_and_retirement() {
    let budget = PersistentTurnBudget {
        instructions: "# Instructions\nBe persistent.".to_string(),
        deadline_template: "The task deadline is {{ deadline }}.".to_string(),
        budget_seconds: 86_400,
        refresh_interval_seconds: Some(43_200),
    };
    let mut previous = None;
    let mut history = Vec::new();

    let steps = [
        (
            PersistentTurnBudgetState::Inactive,
            None,
            /*expect_persisted*/ false,
        ),
        (
            PersistentTurnBudgetState::new("turn-1", &budget, "2026-12-29 00:00:00 UTC"),
            Some(
                "<developer_instructions># Instructions\nBe persistent.</developer_instructions>\n\nThe task deadline is 2026-12-29 00:00:00 UTC.",
            ),
            /*expect_persisted*/ true,
        ),
        (
            PersistentTurnBudgetState::new("turn-1", &budget, "2026-12-29 00:00:00 UTC"),
            None,
            /*expect_persisted*/ true,
        ),
        (
            PersistentTurnBudgetState::new("turn-1", &budget, "2026-12-29 12:00:00 UTC"),
            Some(
                "<developer_instructions>The task deadline is 2026-12-29 12:00:00 UTC. This replaces the previous task deadline.</developer_instructions>",
            ),
            /*expect_persisted*/ true,
        ),
        (
            PersistentTurnBudgetState::new("turn-2", &budget, "2026-12-29 12:00:00 UTC"),
            Some(
                "<developer_instructions># Instructions\nBe persistent.</developer_instructions>\n\nThe task deadline is 2026-12-29 12:00:00 UTC.",
            ),
            /*expect_persisted*/ true,
        ),
        (
            PersistentTurnBudgetState::Inactive,
            Some("The previous reasoning budget and deadline no longer apply."),
            /*expect_persisted*/ false,
        ),
        (
            PersistentTurnBudgetState::Inactive,
            None,
            /*expect_persisted*/ false,
        ),
    ];

    for (section, expected, expect_persisted) in steps {
        let mut world_state = WorldState::default();
        world_state.add_section(section);
        let updates = world_state
            .render_history_diff(previous.as_ref(), &history)
            .into_iter()
            .map(ContextualUserFragment::into_boxed_response_item)
            .collect::<Vec<_>>();
        assert_eq!(
            updates,
            expected
                .map(|text| {
                    ContextualUserFragment::into(PersistentTurnBudgetFragment(text.to_string()))
                })
                .into_iter()
                .collect::<Vec<_>>()
        );
        let snapshot = world_state.snapshot();
        assert_eq!(
            snapshot
                .clone()
                .into_object()
                .contains_key(PersistentTurnBudgetState::ID),
            expect_persisted
        );
        history.extend(updates);
        previous = Some(snapshot);
    }
}
