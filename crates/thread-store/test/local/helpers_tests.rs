use codex_rollout::ThreadItem;
use pretty_assertions::assert_eq;
use uuid::Uuid;

use super::*;

#[test]
fn stored_thread_from_rollout_item_returns_logical_rollout_path() {
    let uuid = Uuid::from_u128(1);
    let compressed_path = PathBuf::from(format!(
        "/tmp/sessions/2025/01/03/rollout-2025-01-03T12-00-00-{uuid}.jsonl.zst"
    ));
    let thread = stored_thread_from_rollout_item(
        ThreadItem {
            path: compressed_path.clone(),
            ..Default::default()
        },
        /*archived*/ false,
        "test-provider",
    )
    .expect("stored thread");

    assert_eq!(
        thread.rollout_path,
        Some(compressed_path.with_file_name(format!("rollout-2025-01-03T12-00-00-{uuid}.jsonl")))
    );
}
