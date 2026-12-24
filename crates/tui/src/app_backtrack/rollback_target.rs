use super::BacktrackRollbackTarget;
use crate::chatwidget::ChatWidget;
use crate::chatwidget::UserMessage;
use crate::chatwidget::mention_bindings_from_user_inputs;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnStatus;
use codex_app_server_protocol::UserInput;
use color_eyre::eyre::Result;
use color_eyre::eyre::bail;

#[derive(Clone, Copy)]
enum RollbackEntry<'a> {
    PersistedPrompt {
        turn_index: usize,
        content: &'a [UserInput],
    },
    UnpersistedPrompt {
        turn_index: usize,
    },
}

impl RollbackEntry<'_> {
    fn turn_index(self) -> usize {
        match self {
            Self::PersistedPrompt { turn_index, .. } | Self::UnpersistedPrompt { turn_index } => {
                turn_index
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct AlignmentScore {
    exact_matches: usize,
    position_sum: usize,
}

impl AlignmentScore {
    fn with_match(self, entry_index: usize, exact: bool) -> Self {
        Self {
            exact_matches: self.exact_matches.saturating_add(usize::from(exact)),
            position_sum: self.position_sum.saturating_add(entry_index),
        }
    }
}

#[derive(Clone, Copy, Default)]
enum AlignmentStep {
    #[default]
    Unavailable,
    Match,
    SkipUnpersisted,
}

/// Find the persisted turn boundary for a prompt selected from the TUI transcript.
///
/// UserPromptSubmit hooks can stop a turn before its user message is persisted. The TUI has
/// already rendered that prompt, while app-server history contains only an empty turn boundary.
/// Alignment therefore treats user-less turns as optional wildcard slots, preferring exact
/// persisted prompt matches and the newest valid alignment. This also skips unrelated user-less
/// turns such as compactions without shifting later prompt selections.
pub(crate) fn backtrack_rollback_target(
    turns: &[Turn],
    transcript_prompts: &[UserMessage],
    newer_user_messages: usize,
    prompt: &mut UserMessage,
) -> Result<BacktrackRollbackTarget> {
    let Some(selected_prompt_index) = transcript_prompts
        .len()
        .checked_sub(newer_user_messages.saturating_add(/*rhs*/ 1))
    else {
        bail!("the selected prompt was not found in the persisted thread");
    };
    if !prompts_match(&transcript_prompts[selected_prompt_index], prompt) {
        bail!("the selected transcript prompt no longer matches the persisted thread");
    }

    let entries = rollback_entries(turns);
    let Some(alignment) = align_transcript_prompts(transcript_prompts, &entries) else {
        bail!("the selected transcript prompt no longer matches the persisted thread");
    };
    let entry = entries[alignment[selected_prompt_index]];
    let turn_index = entry.turn_index();
    let turn = &turns[turn_index];
    if matches!(turn.status, TurnStatus::InProgress) {
        bail!("the selected prompt belongs to a turn that is still in progress");
    }

    if let RollbackEntry::PersistedPrompt { content, .. } = entry {
        let display = ChatWidget::user_message_display_from_inputs(content);
        prompt.mention_bindings = mention_bindings_from_user_inputs(content, &display.message);
    }
    let legacy_num_turns = turns[turn_index..]
        .iter()
        .flat_map(|turn| &turn.items)
        .filter(|item| matches!(item, ThreadItem::UserMessage { .. }))
        .count();
    let Ok(legacy_num_turns) = u32::try_from(legacy_num_turns) else {
        bail!("the selected prompt requires rolling back too many turns");
    };
    Ok(BacktrackRollbackTarget {
        before_turn_id: turn.id.clone(),
        legacy_num_turns,
        removed_turn_ids: turns[turn_index..]
            .iter()
            .map(|turn| turn.id.clone())
            .collect(),
    })
}

fn rollback_entries(turns: &[Turn]) -> Vec<RollbackEntry<'_>> {
    let mut entries = Vec::new();
    let mut review_mode = false;
    for (turn_index, turn) in turns.iter().enumerate() {
        let hidden_nested_review_turn = turn_index
            .checked_sub(/*rhs*/ 1)
            .and_then(|index| turns.get(index))
            .is_some_and(|previous| is_hidden_nested_review_turn(previous, turn));
        let mut has_user_message = false;
        for item in &turn.items {
            let content = match item {
                ThreadItem::EnteredReviewMode { .. } => {
                    review_mode = true;
                    continue;
                }
                ThreadItem::ExitedReviewMode { .. } => {
                    review_mode = false;
                    continue;
                }
                ThreadItem::UserMessage { content, .. } => {
                    has_user_message = true;
                    content
                }
                _ => continue,
            };
            if review_mode || hidden_nested_review_turn {
                continue;
            }

            let display = ChatWidget::user_message_display_from_inputs(content);
            if display.message.trim().is_empty()
                && display.text_elements.is_empty()
                && display.local_images.is_empty()
                && display.remote_image_urls.is_empty()
            {
                continue;
            }
            entries.push(RollbackEntry::PersistedPrompt {
                turn_index,
                content,
            });
        }
        if !has_user_message {
            entries.push(RollbackEntry::UnpersistedPrompt { turn_index });
        }
    }
    entries
}

fn align_transcript_prompts(
    prompts: &[UserMessage],
    entries: &[RollbackEntry<'_>],
) -> Option<Vec<usize>> {
    if prompts.is_empty() {
        return Some(Vec::new());
    }

    // scores[i][j] aligns the first i transcript prompts to a suffix ending at entry j. A
    // persisted prompt cannot be skipped once alignment has started; a user-less turn can either
    // represent a locally rendered, hook-blocked prompt or be skipped as unrelated history. The
    // alignment may end before the newest persisted entry because an Esc interruption can persist
    // its tail before the corresponding TUI transcript event is rendered.
    let mut previous_scores = vec![Some(AlignmentScore::default()); entries.len() + 1];
    let mut steps = vec![vec![AlignmentStep::Unavailable; entries.len() + 1]; prompts.len() + 1];
    for prompt_index in 1..=prompts.len() {
        let mut current_scores = vec![None; entries.len() + 1];
        for entry_index in 1..=entries.len() {
            let entry = entries[entry_index - 1];
            match entry {
                RollbackEntry::PersistedPrompt { content, .. } => {
                    if prompt_matches_content(&prompts[prompt_index - 1], content)
                        && let Some(score) = previous_scores[entry_index - 1]
                    {
                        current_scores[entry_index] =
                            Some(score.with_match(entry_index - 1, /*exact*/ true));
                        steps[prompt_index][entry_index] = AlignmentStep::Match;
                    }
                }
                RollbackEntry::UnpersistedPrompt { .. } => {
                    let skipped = current_scores[entry_index - 1];
                    let matched = previous_scores[entry_index - 1]
                        .map(|score| score.with_match(entry_index - 1, /*exact*/ false));
                    if matched > skipped {
                        current_scores[entry_index] = matched;
                        steps[prompt_index][entry_index] = AlignmentStep::Match;
                    } else if skipped.is_some() {
                        current_scores[entry_index] = skipped;
                        steps[prompt_index][entry_index] = AlignmentStep::SkipUnpersisted;
                    }
                }
            }
        }
        previous_scores = current_scores;
    }
    let entry_index = previous_scores
        .iter()
        .enumerate()
        .filter_map(|(entry_index, score)| score.map(|score| (entry_index, score)))
        .max_by_key(|(_, score)| *score)?
        .0;

    let mut alignment = vec![0; prompts.len()];
    let mut prompt_index = prompts.len();
    let mut entry_index = entry_index;
    while prompt_index > 0 {
        match steps[prompt_index][entry_index] {
            AlignmentStep::Match => {
                alignment[prompt_index - 1] = entry_index - 1;
                prompt_index -= 1;
                entry_index -= 1;
            }
            AlignmentStep::SkipUnpersisted => entry_index -= 1,
            AlignmentStep::Unavailable => return None,
        }
    }
    Some(alignment)
}

fn prompt_matches_content(prompt: &UserMessage, content: &[UserInput]) -> bool {
    let display = ChatWidget::user_message_display_from_inputs(content);
    prompt.text == display.message
        && prompt.text_elements == display.text_elements
        && prompt.remote_image_urls == display.remote_image_urls
        && prompt
            .local_images
            .iter()
            .map(|image| &image.path)
            .eq(display.local_images.iter())
}

fn prompts_match(left: &UserMessage, right: &UserMessage) -> bool {
    left.text == right.text
        && left.text_elements == right.text_elements
        && left.local_images == right.local_images
        && left.remote_image_urls == right.remote_image_urls
}

/// Returns whether a turn is the reconstructed inline-review child with duplicated prompt inputs.
pub(crate) fn is_hidden_nested_review_turn(previous: &Turn, turn: &Turn) -> bool {
    if previous.status != TurnStatus::Completed
        || turn.status != TurnStatus::Interrupted
        || turn.completed_at.is_some()
        || !previous
            .items
            .iter()
            .any(|item| matches!(item, ThreadItem::EnteredReviewMode { .. }))
        || !previous
            .items
            .iter()
            .any(|item| matches!(item, ThreadItem::ExitedReviewMode { .. }))
    {
        return false;
    }

    let mut user_messages = turn.items.iter().filter_map(|item| match item {
        ThreadItem::UserMessage { content, .. } => Some(content),
        _ => None,
    });
    matches!(
        (
            user_messages.next(),
            user_messages.next(),
            user_messages.next(),
        ),
        (Some(first), Some(second), None) if first == second
    )
}

#[cfg(test)]
#[path = "../../test/app_backtrack/rollback_target_tests.rs"]
mod tests;
