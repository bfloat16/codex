use std::sync::Arc;

use codex_history::ResponseItemEnvelope;
use codex_history::RetainedContext;
use codex_protocol::config_types::ModeKind;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use pretty_assertions::assert_eq;

use super::*;
use crate::state::AutoCompactWindowIds;

fn sample_checkpoint(turn_id: &str, messages: &[&str]) -> ContextCheckpoint {
    let items = messages
        .iter()
        .map(|text| {
            ResponseItemEnvelope::new(ResponseItem::Message {
                id: None,
                role: "user".to_string(),
                content: vec![ContentItem::InputText {
                    text: (*text).to_string(),
                }],
                phase: None,
                internal_chat_message_metadata_passthrough: None,
            })
        })
        .collect::<Vec<_>>();
    ContextCheckpoint {
        turn_id: turn_id.to_string(),
        items: Arc::new(items),
        reference_context_item: None,
        world_state_baseline: None,
        previous_turn_settings: None,
        retained_context: Arc::new(RetainedContext::default()),
        guardian_history: None,
        auto_compact_window: AutoCompactWindow::new_with_ids(AutoCompactWindowIds::new_initial()),
        token_info: None,
        latest_token_usage_record: None,
        next_turn_is_first: messages.is_empty(),
        collaboration_mode: ModeKind::Default,
        is_user_turn: true,
    }
}

#[test]
fn take_and_truncate_restores_exact_checkpoint_and_drops_later_turns() {
    let mut store = ContextCheckpointStore::default();
    store.record(sample_checkpoint("t1", &[]));
    store.record(sample_checkpoint("t2", &["msg1"]));
    store.record(sample_checkpoint("t3", &["msg1", "msg2"]));

    assert_eq!(store.turn_ids(), vec!["t1", "t2", "t3"]);
    assert_eq!(store.nth_turn_id_from_end(1), Some("t3".to_string()));
    assert_eq!(store.nth_turn_id_from_end(2), Some("t2".to_string()));
    assert_eq!(store.nth_turn_id_from_end(10), Some("t1".to_string()));

    let restored = store.take_and_truncate("t2").expect("checkpoint t2");
    assert_eq!(restored.turn_id, "t2");
    assert_eq!(restored.items.len(), 1);
    assert_eq!(store.turn_ids(), vec!["t1"]);
    assert!(store.find("t2").is_none());
    assert!(store.find("t3").is_none());
}
