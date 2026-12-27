use super::advancing_cursor;
use super::truncate_turns_at_latest_compaction;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnItemsView;
use codex_app_server_protocol::TurnStatus;
use pretty_assertions::assert_eq;
use std::collections::HashSet;

#[test]
fn advancing_cursor_rejects_repeated_cursors() {
    let mut seen_cursors = HashSet::new();
    assert_eq!(
        advancing_cursor(
            /*current*/ None,
            Some("first".to_string()),
            &mut seen_cursors,
        ),
        Some("first".to_string())
    );
    assert_eq!(
        advancing_cursor(Some("first"), Some("second".to_string()), &mut seen_cursors,),
        Some("second".to_string())
    );
    assert_eq!(
        advancing_cursor(Some("second"), Some("first".to_string()), &mut seen_cursors,),
        None
    );
    assert_eq!(
        advancing_cursor(Some("second"), /*next*/ None, &mut seen_cursors),
        None
    );
}

#[test]
fn truncate_turns_at_latest_compaction_keeps_latest_boundary_and_subsequent_turns() {
    let make_turn = |id: &str, items: Vec<ThreadItem>| Turn {
        id: id.to_string(),
        items,
        items_view: TurnItemsView::Summary,
        status: TurnStatus::Completed,
        error: None,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    };
    let mut turns = vec![
        make_turn(
            "turn-1",
            vec![ThreadItem::AgentMessage {
                id: "m1".to_string(),
                text: "old".to_string(),
                phase: None,
                delivery: None,
                questions: None,
            }],
        ),
        make_turn(
            "turn-compact-1",
            vec![ThreadItem::ContextCompaction {
                id: "c1".to_string(),
            }],
        ),
        make_turn(
            "turn-2",
            vec![
                ThreadItem::AgentMessage {
                    id: "m2-pre".to_string(),
                    text: "pre-compact".to_string(),
                    phase: None,
                    delivery: None,
                    questions: None,
                },
                ThreadItem::ContextCompaction {
                    id: "c2".to_string(),
                },
                ThreadItem::AgentMessage {
                    id: "m2-post".to_string(),
                    text: "post-compact".to_string(),
                    phase: None,
                    delivery: None,
                    questions: None,
                },
            ],
        ),
        make_turn(
            "turn-3",
            vec![ThreadItem::AgentMessage {
                id: "m3".to_string(),
                text: "latest".to_string(),
                phase: None,
                delivery: None,
                questions: None,
            }],
        ),
    ];

    truncate_turns_at_latest_compaction(&mut turns);

    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].id, "turn-2");
    assert_eq!(turns[0].items.len(), 2);
    assert!(matches!(
        turns[0].items[0],
        ThreadItem::ContextCompaction { ref id } if id == "c2"
    ));
    assert_eq!(turns[1].id, "turn-3");
}
