use super::*;
use pretty_assertions::assert_eq;

#[test]
fn tracks_prefill_and_window_boundaries() {
    let mut window = AutoCompactWindow::new_with_ids(AutoCompactWindowIds::new_initial());

    assert_eq!(window.window_number(), 0);
    let initial_window_id = window.ids().window_id;
    assert_eq!(initial_window_id.get_version_num(), 7);
    assert_eq!(
        window.ids(),
        AutoCompactWindowIds {
            first_window_id: initial_window_id,
            previous_window_id: None,
            window_id: initial_window_id,
        }
    );
    let first_window_id = initial_window_id;
    let restored_window_id = Uuid::now_v7();
    let restored_previous_window_id = Uuid::now_v7();
    window.restore(
        /*window_number*/ 3,
        AutoCompactWindowIds {
            first_window_id,
            previous_window_id: Some(restored_previous_window_id),
            window_id: restored_window_id,
        },
    );
    assert_eq!(window.window_number(), 3);
    assert_eq!(window.ids().window_id, restored_window_id);
    assert!(window.claim_token_budget_reminder());
    assert!(!window.claim_token_budget_reminder());
    assert!(window.claim_auto_compact_fallback());
    assert!(!window.claim_auto_compact_fallback());
    window.request_new_context_window();
    assert!(window.take_new_context_window_request());
    assert!(!window.take_new_context_window_request());
    window.request_new_context_window();
    let (window_number, ids) = window.advance();
    assert_eq!(window_number, 4);
    assert_eq!(window.window_number(), 4);
    assert_eq!(window.ids(), ids);
    assert_eq!(ids.first_window_id, first_window_id);
    assert_eq!(ids.previous_window_id, Some(restored_window_id));
    assert_eq!(ids.window_id.get_version_num(), 7);
    assert_ne!(ids.window_id, restored_window_id);
    assert!(!window.take_new_context_window_request());
    assert!(window.claim_token_budget_reminder());
    assert!(window.claim_auto_compact_fallback());

    assert_eq!(
        window.snapshot(),
        AutoCompactWindowSnapshot {
            prefill_input_tokens: None,
        }
    );

    window.set_estimated_prefill(/*tokens*/ 150);
    assert_eq!(
        window.snapshot(),
        AutoCompactWindowSnapshot {
            prefill_input_tokens: Some(150),
        }
    );

    window.ensure_server_observed_prefill_from_usage(&TokenUsage {
        input_tokens: 120,
        total_tokens: 170,
        ..Default::default()
    });
    assert_eq!(
        window.snapshot(),
        AutoCompactWindowSnapshot {
            prefill_input_tokens: Some(120),
        }
    );

    window.ensure_server_observed_prefill_from_usage(&TokenUsage {
        input_tokens: 130,
        total_tokens: 180,
        ..Default::default()
    });
    window.set_estimated_prefill(/*tokens*/ 90);
    assert_eq!(
        window.snapshot(),
        AutoCompactWindowSnapshot {
            prefill_input_tokens: Some(120),
        }
    );
}
