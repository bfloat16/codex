//! Keeps persistent-mode developer instructions current without repeating unchanged context.
//! Mode changes retire prior instructions; missing catalog values use the bundled default.

use super::PreviousSectionState;
use super::WorldStateHash;
use super::WorldStateSection;
use crate::context::ContextualUserFragment;
use codex_protocol::models::ContentItemKind;
use codex_protocol::openai_models::PersistentTurnBudget;
use codex_protocol::openai_models::ReasoningEffort;
use serde::Deserialize;
use serde::Serialize;

const DEFAULT_INSTRUCTIONS: &str = include_str!("../../../assets/persistent_mode.md");
const REPLACEMENT_NOTICE: &str = "These persistent-mode instructions replace all previously provided persistent-mode instructions.";
const REMOVAL_NOTICE: &str =
    "The previously provided persistent-mode instructions no longer apply.";

#[derive(Clone, Debug)]
pub(crate) struct PersistentModeState {
    instructions: String,
}

impl ContextualUserFragment for PersistentModeState {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("persistent_mode.instructions".to_string())
    }

    fn role(&self) -> &'static str {
        "developer"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<persistent_mode>", "</persistent_mode>")
    }

    fn body(&self) -> String {
        format!("\n{}\n", self.instructions)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PersistentModeSnapshot {
    // Keep an object: JSON null would delete the section and lose its disabled state.
    instructions: Option<WorldStateHash>,
}

impl PersistentModeState {
    pub(crate) fn new(
        reasoning_effort: Option<&ReasoningEffort>,
        catalog_instructions: Option<&str>,
        send_user_message_async_available: bool,
    ) -> Self {
        let instructions = if reasoning_effort == Some(&ReasoningEffort::Persistent) {
            catalog_instructions
                .unwrap_or(DEFAULT_INSTRUCTIONS)
                .trim()
                .replace(
                    "{{ approval_request_channel }}",
                    if send_user_message_async_available {
                        " via functions.send_user_message_async"
                    } else {
                        ""
                    },
                )
        } else {
            String::new()
        };
        Self { instructions }
    }
}

impl WorldStateSection for PersistentModeState {
    const ID: &'static str = "persistent_mode";
    type Snapshot = PersistentModeSnapshot;

    fn snapshot(&self) -> Self::Snapshot {
        PersistentModeSnapshot {
            instructions: (!self.instructions.is_empty())
                .then(|| WorldStateHash::from_fragment(self)),
        }
    }

    fn matches_legacy_fragment(role: &str, text: &str) -> bool {
        role == "developer" && Self::matches_text(text)
    }

    fn has_retained_fragment_matcher() -> bool {
        true
    }

    fn matches_retained_fragment(role: &str, text: &str) -> bool {
        Self::matches_legacy_fragment(role, text)
    }

    fn render_diff(
        &self,
        previous: PreviousSectionState<'_, Self::Snapshot>,
    ) -> Option<Box<dyn ContextualUserFragment>> {
        if matches!(previous, PreviousSectionState::Known(previous) if previous == &self.snapshot())
        {
            return None;
        }
        let previous_had_instructions = match previous {
            PreviousSectionState::Absent => false,
            PreviousSectionState::Unknown => true,
            PreviousSectionState::Known(previous) => previous.instructions.is_some(),
        };
        let instructions = match (self.instructions.as_str(), previous_had_instructions) {
            ("", false) => return None,
            ("", true) => REMOVAL_NOTICE.to_string(),
            (instructions, true) => format!("{REPLACEMENT_NOTICE}\n\n{instructions}"),
            (instructions, false) => instructions.to_string(),
        };
        Some(Box::new(Self { instructions }))
    }
}

/// Model-catalog time budget and deadline for a single root Persistent turn.
///
/// A fresh context window or new turn emits the full instructions and deadline; within a
/// turn only deadline renewals are emitted. Leaving Persistent mode retires the budget.
#[derive(Clone, Debug, Default)]
pub(crate) enum PersistentTurnBudgetState {
    #[default]
    Inactive,
    Active {
        turn_id: String,
        instructions: String,
        deadline_message: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PersistentTurnBudgetSnapshot {
    instructions: Option<WorldStateHash>,
    deadline: Option<WorldStateHash>,
}

#[derive(Clone, Debug)]
struct PersistentTurnBudgetFragment(String);

impl ContextualUserFragment for PersistentTurnBudgetFragment {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("persistent_mode.turn_budget".to_string())
    }

    fn role(&self) -> &'static str {
        "developer"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("", "")
    }

    fn body(&self) -> String {
        self.0.clone()
    }

    fn requires_separate_message(&self) -> bool {
        true
    }
}

impl PersistentTurnBudgetState {
    pub(crate) fn new(turn_id: &str, budget: &PersistentTurnBudget, deadline: &str) -> Self {
        Self::Active {
            turn_id: turn_id.to_owned(),
            instructions: budget.instructions.clone(),
            deadline_message: budget.deadline_template.replace("{{ deadline }}", deadline),
        }
    }
}

impl WorldStateSection for PersistentTurnBudgetState {
    const ID: &'static str = "persistent_turn_budget";
    type Snapshot = PersistentTurnBudgetSnapshot;

    fn should_persist(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    fn snapshot(&self) -> Self::Snapshot {
        match self {
            Self::Inactive => PersistentTurnBudgetSnapshot::default(),
            Self::Active {
                turn_id,
                instructions,
                deadline_message,
            } => PersistentTurnBudgetSnapshot {
                // Consecutive turns may start within the same clock second.
                instructions: Some(WorldStateHash::from_text(&format!(
                    "{turn_id}\0{instructions}"
                ))),
                deadline: Some(WorldStateHash::from_text(deadline_message)),
            },
        }
    }

    fn render_diff(
        &self,
        previous: PreviousSectionState<'_, Self::Snapshot>,
    ) -> Option<Box<dyn ContextualUserFragment>> {
        let current = self.snapshot();
        let text = match self {
            Self::Inactive => {
                if matches!(previous, PreviousSectionState::Absent)
                    || matches!(previous, PreviousSectionState::Known(old) if old == &current)
                {
                    return None;
                }
                "The previous reasoning budget and deadline no longer apply.".to_owned()
            }
            Self::Active {
                instructions,
                deadline_message,
                ..
            } => match previous {
                PreviousSectionState::Known(old) if old == &current => return None,
                PreviousSectionState::Known(old) if old.instructions == current.instructions => {
                    format!(
                        "<developer_instructions>{deadline_message} This replaces the previous task deadline.</developer_instructions>"
                    )
                }
                _ => format!(
                    "<developer_instructions>{instructions}</developer_instructions>\n\n{deadline_message}"
                ),
            },
        };
        Some(Box::new(PersistentTurnBudgetFragment(text)))
    }
}

#[cfg(test)]
#[path = "../../../test/context/world_state/persistent_mode_tests.rs"]
mod tests;
