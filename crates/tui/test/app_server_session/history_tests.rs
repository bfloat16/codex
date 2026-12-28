use super::RESUME_COMPACTION_HISTORY_LIMIT;
use super::advancing_cursor;
use super::truncate_turns_at_compaction_limit;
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
fn truncate_turns_at_compaction_limit_keeps_last_three_compactions() {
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
    let agent_msg = |id: &str, text: &str| ThreadItem::AgentMessage {
        id: id.to_string(),
        text: text.to_string(),
        phase: None,
        delivery: None,
    };
    let compact = |id: &str| ThreadItem::ContextCompaction { id: id.to_string() };

    let mut turns = vec![
        make_turn("turn-0", vec![agent_msg("m0", "oldest")]),
        make_turn("turn-c1", vec![compact("c1"), agent_msg("m1", "after c1")]),
        make_turn(
            "turn-c2",
            vec![
                agent_msg("m2-pre", "before c2"),
                compact("c2"),
                agent_msg("m2-post", "after c2"),
            ],
        ),
        make_turn("turn-c3", vec![compact("c3"), agent_msg("m3", "after c3")]),
        make_turn("turn-c4", vec![compact("c4"), agent_msg("m4", "after c4")]),
        make_turn("turn-5", vec![agent_msg("m5", "latest")]),
    ];

    truncate_turns_at_compaction_limit(&mut turns, RESUME_COMPACTION_HISTORY_LIMIT);

    assert_eq!(
        turns
            .iter()
            .map(|turn| turn.id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-c2", "turn-c3", "turn-c4", "turn-5"]
    );
    assert_eq!(turns[0].items.len(), 2);
    assert!(matches!(
        turns[0].items[0],
        ThreadItem::ContextCompaction { ref id } if id == "c2"
    ));

    // When fewer than 3 compactions exist, keep all turns intact.
    let mut short_turns = vec![
        make_turn("turn-a", vec![agent_msg("ma", "before")]),
        make_turn("turn-b", vec![compact("cb"), agent_msg("mb", "after")]),
    ];
    truncate_turns_at_compaction_limit(&mut short_turns, RESUME_COMPACTION_HISTORY_LIMIT);
    assert_eq!(short_turns.len(), 2);
    assert_eq!(short_turns[0].id, "turn-a");
}

#[test]
fn without_syntax_highlighting_preserves_lines_and_restores_state() {
    let sample = "fn main() {\n    println!(\"hi\");\n}\n";
    let plain_lines = crate::render::highlight::without_syntax_highlighting(|| {
        assert_eq!(
            crate::render::highlight::highlight_code_to_styled_spans(sample, "rust"),
            None
        );
        crate::render::highlight::highlight_code_to_lines(sample, "rust")
    });
    let styled_lines = crate::render::highlight::highlight_code_to_lines(sample, "rust");

    let plain_text: Vec<String> = plain_lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();
    let styled_text: Vec<String> = styled_lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect();
    assert_eq!(plain_text, styled_text);
    assert!(
        crate::render::highlight::highlight_code_to_styled_spans(sample, "rust").is_some(),
        "highlighting should be restored after without_syntax_highlighting returns"
    );
}
