//! Bounds combined hydrated audio size across multi-turn history so Responses API
//! requests stay within the 64 MiB combined audio input budget.
//!
//! Current-turn user messages and unsampled tool outputs are preserved first; older audio
//! recordings are evicted oldest-first and replaced with concise text placeholders.

use std::collections::BTreeMap;

use crate::event_mapping::is_contextual_user_message_content;
use codex_history::ResponseItemEnvelope;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::is_audio_close_tag_text;
use codex_protocol::models::is_audio_open_tag_text;
use codex_protocol::models::is_local_audio_close_tag_text;
use codex_protocol::models::is_local_audio_open_tag_text;
use codex_utils_audio::estimated_hydrated_audio_bytes;

/// Maximum combined hydrated PCM audio bytes allowed in a single model request.
pub(crate) const MAX_HYDRATED_AUDIO_BYTES: u64 = 64 * 1024 * 1024;
pub(crate) const AUDIO_OMITTED_PLACEHOLDER: &str =
    "[Audio omitted to fit the combined audio limit.]";

pub(crate) fn envelopes_have_audio(envelopes: &[ResponseItemEnvelope]) -> bool {
    envelopes.iter().any(|entry| item_has_audio(&entry.item))
}

/// Trims older audio items in `envelopes` when combined hydrated audio bytes exceed `budget_bytes`.
///
/// Audio from the latest user turn onward is prioritized so the active request's audio reaches
/// the model even when older turns accumulated large recordings. Returns `true` when at least
/// one audio part was evicted.
pub(crate) fn trim_excess_audio_envelopes(
    envelopes: &mut [ResponseItemEnvelope],
    budget_bytes: u64,
) -> bool {
    if !envelopes_have_audio(envelopes) {
        return false;
    }

    let latest_user_turn_index = envelopes
        .iter()
        .rposition(|entry| {
            matches!(
                &entry.item,
                ResponseItem::Message { role, content, .. }
                    if role == "user" && !is_contextual_user_message_content(content)
            )
        })
        .unwrap_or(0);

    let edits = collect_excess_audio_edits(
        envelopes.iter().map(|entry| &entry.item),
        budget_bytes,
        |index| index >= latest_user_turn_index,
    );
    if edits.is_empty() {
        return false;
    }

    apply_audio_edits(envelopes, &edits);
    true
}

fn item_has_audio(item: &ResponseItem) -> bool {
    match item {
        ResponseItem::Message { content, .. } => content
            .iter()
            .any(|part| matches!(part, ContentItem::InputAudio { .. })),
        ResponseItem::FunctionCallOutput { output, .. }
        | ResponseItem::CustomToolCallOutput { output, .. } => output
            .content_items()
            .into_iter()
            .flatten()
            .any(|part| matches!(part, FunctionCallOutputContentItem::InputAudio { .. })),
        _ => false,
    }
}

fn audio_parts_of_item(item: &ResponseItem) -> Vec<(usize, &str)> {
    match item {
        ResponseItem::Message { content, .. } => content
            .iter()
            .enumerate()
            .filter_map(|(idx, part)| match part {
                ContentItem::InputAudio { audio_url } => Some((idx, audio_url.as_str())),
                ContentItem::InputText { .. }
                | ContentItem::InputImage { .. }
                | ContentItem::OutputText { .. } => None,
            })
            .collect(),
        ResponseItem::FunctionCallOutput { output, .. }
        | ResponseItem::CustomToolCallOutput { output, .. } => output
            .content_items()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(idx, part)| match part {
                FunctionCallOutputContentItem::InputAudio { audio_url } => {
                    Some((idx, audio_url.as_str()))
                }
                FunctionCallOutputContentItem::InputText { .. }
                | FunctionCallOutputContentItem::InputImage { .. }
                | FunctionCallOutputContentItem::EncryptedContent { .. } => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn collect_excess_audio_edits<'a>(
    items: impl DoubleEndedIterator<Item = &'a ResponseItem> + ExactSizeIterator + Clone,
    budget_bytes: u64,
    is_required: impl Fn(usize) -> bool,
) -> BTreeMap<usize, Vec<usize>> {
    let mut remaining = budget_bytes;
    let mut edits: BTreeMap<usize, Vec<usize>> = BTreeMap::new();

    // Reserve budget for required (current-turn) audio first, then keep newest older recordings.
    for reserve in [true, false] {
        for (item_index, item) in items.clone().enumerate().rev() {
            if is_required(item_index) != reserve {
                continue;
            }
            for (part_index, audio_url) in audio_parts_of_item(item).into_iter().rev() {
                let cost = estimated_hydrated_audio_bytes(audio_url);
                // Always keep required recordings and at least one recording overall so provider
                // validation reports single-recording size errors clearly.
                if reserve || remaining == budget_bytes || cost <= remaining {
                    remaining = remaining.saturating_sub(cost);
                } else {
                    edits.entry(item_index).or_default().push(part_index);
                }
            }
        }
    }

    edits
}

fn apply_audio_edits(envelopes: &mut [ResponseItemEnvelope], edits: &BTreeMap<usize, Vec<usize>>) {
    for (&item_index, parts) in edits {
        let Some(envelope) = envelopes.get_mut(item_index) else {
            continue;
        };
        let mut sorted_parts = parts.clone();
        sorted_parts.sort_unstable();
        sorted_parts.dedup();
        sorted_parts.reverse();

        match &mut envelope.item {
            ResponseItem::Message { content, .. } => {
                for part_index in sorted_parts {
                    if part_index >= content.len() {
                        continue;
                    }
                    // Drop matching closing wrapper tag right after the audio part if present.
                    if part_index + 1 < content.len()
                        && let ContentItem::InputText { text } = &content[part_index + 1]
                        && (is_audio_close_tag_text(text) || is_local_audio_close_tag_text(text))
                    {
                        content.remove(part_index + 1);
                    }
                    content[part_index] = ContentItem::InputText {
                        text: AUDIO_OMITTED_PLACEHOLDER.to_string(),
                    };
                    // Drop matching opening wrapper tag right before the audio part if present.
                    if part_index > 0
                        && let ContentItem::InputText { text } = &content[part_index - 1]
                        && (is_audio_open_tag_text(text) || is_local_audio_open_tag_text(text))
                    {
                        content.remove(part_index - 1);
                    }
                }
            }
            ResponseItem::FunctionCallOutput { output, .. }
            | ResponseItem::CustomToolCallOutput { output, .. } => {
                if let Some(content) = output.content_items_mut() {
                    for part_index in sorted_parts {
                        if part_index < content.len() {
                            content[part_index] = FunctionCallOutputContentItem::InputText {
                                text: AUDIO_OMITTED_PLACEHOLDER.to_string(),
                            };
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "../test/compact_audio_tests.rs"]
mod tests;
