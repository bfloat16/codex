use std::collections::HashMap;

use codex_history::ResponseItemEnvelope;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::ResponseItem;
use codex_utils_output_truncation::TruncationPolicy;
use codex_utils_output_truncation::persisted::PERSISTED_OUTPUT_TAG;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::*;

fn text_output_envelope(call_id: &str, text: String) -> ResponseItemEnvelope {
    ResponseItemEnvelope::new(ResponseItem::FunctionCallOutput {
        id: None,
        call_id: Some(call_id.to_string()),
        name: None,
        namespace: None,
        output: FunctionCallOutputPayload {
            body: FunctionCallOutputBody::Text(text),
            success: Some(true),
        },
        internal_chat_message_metadata_passthrough: None,
    })
}

#[tokio::test]
async fn batch_persists_oversized_single_tool_result_preserving_header() {
    let dir = tempdir().expect("tempdir");
    let raw_body = (1..=500)
        .map(|i| format!("row-{i:04}: payload data\n"))
        .collect::<String>();
    let full_text = format!(
        "Chunk ID: c1\nWall time: 0.2500 seconds\nProcess exited with code 0\nOutput:\n{raw_body}"
    );
    let mut envelopes = vec![text_output_envelope("call-big", full_text)];
    let tool_names = HashMap::from([("call-big".to_string(), "mcp__srv__query".to_string())]);

    apply_tool_result_persistence_for_turn_batch_with_limits(
        dir.path(),
        "sess-1",
        &mut envelopes,
        &tool_names,
        TruncationPolicy::Tokens(10_000),
        /*default_per_tool_threshold*/ 4_000,
        /*per_turn_aggregate_limit*/ 200_000,
    )
    .await;

    let ResponseItem::FunctionCallOutput { output, .. } = &envelopes[0].item else {
        panic!("expected FunctionCallOutput");
    };
    let text = output.body.to_text().expect("text body");
    assert!(
        text.starts_with(
            "Chunk ID: c1\nWall time: 0.2500 seconds\nProcess exited with code 0\nOutput:\n<persisted-output>"
        ),
        "header should be preserved before <persisted-output>, got:\n{text}"
    );
    assert!(text.contains("Preview (first 2 KB):"));
    assert!(text.contains("row-0001: payload data"));

    // Only the body (without metadata header) is written to disk.
    let saved = tool_result_path(dir.path(), "sess-1", "call-big", /*is_json*/ false);
    assert_eq!(
        tokio::fs::read_to_string(&saved).await.expect("saved file"),
        raw_body
    );
}

#[tokio::test]
async fn batch_enforces_per_turn_aggregate_budget_on_largest_results_first() {
    let dir = tempdir().expect("tempdir");
    let small = "s".repeat(1_000);
    let medium = "m".repeat(3_000);
    let large = "l".repeat(4_500);
    let mut envelopes = vec![
        text_output_envelope("call-small", small.clone()),
        text_output_envelope("call-medium", medium.clone()),
        text_output_envelope("call-large", large.clone()),
    ];
    let tool_names = HashMap::new();

    // Each item is under per_tool_threshold (5_000), but total is 8_500 > 6_500.
    // Only the largest (`call-large`) should be persisted so remaining drops below 6_500.
    apply_tool_result_persistence_for_turn_batch_with_limits(
        dir.path(),
        "sess-agg",
        &mut envelopes,
        &tool_names,
        TruncationPolicy::Tokens(10_000),
        /*default_per_tool_threshold*/ 5_000,
        /*per_turn_aggregate_limit*/ 6_500,
    )
    .await;

    let get_text = |env: &ResponseItemEnvelope| match &env.item {
        ResponseItem::FunctionCallOutput { output, .. } => output.body.to_text().unwrap(),
        other => panic!("unexpected item: {other:?}"),
    };

    assert_eq!(get_text(&envelopes[0]), small);
    assert_eq!(get_text(&envelopes[1]), medium);
    assert!(get_text(&envelopes[2]).starts_with(PERSISTED_OUTPUT_TAG));

    let saved = tool_result_path(dir.path(), "sess-agg", "call-large", /*is_json*/ false);
    assert_eq!(
        tokio::fs::read_to_string(&saved)
            .await
            .expect("saved large"),
        large
    );
}

#[tokio::test]
async fn batch_does_not_bloat_small_results_in_pass_two() {
    let dir = tempdir().expect("tempdir");
    let mut envelopes: Vec<ResponseItemEnvelope> = (0..10)
        .map(|i| text_output_envelope(&format!("call-tiny-{i}"), "x".repeat(1_000)))
        .collect();
    let tool_names = HashMap::new();

    // Total is 10_000 > 5_000, but every item is 1_000 bytes (< 2 KiB preview notice).
    // Pass 2 must leave them untouched rather than bloating them with larger notices.
    apply_tool_result_persistence_for_turn_batch_with_limits(
        dir.path(),
        "sess-nobloat",
        &mut envelopes,
        &tool_names,
        TruncationPolicy::Tokens(10_000),
        /*default_per_tool_threshold*/ 5_000,
        /*per_turn_aggregate_limit*/ 5_000,
    )
    .await;

    for env in &envelopes {
        let ResponseItem::FunctionCallOutput { output, .. } = &env.item else {
            panic!("expected FunctionCallOutput");
        };
        assert_eq!(output.body.to_text().unwrap().len(), 1_000);
    }
}

#[tokio::test]
async fn batch_skips_image_outputs_and_guards_empty_text_outputs() {
    let dir = tempdir().expect("tempdir");
    let image_env = ResponseItemEnvelope::new(ResponseItem::FunctionCallOutput {
        id: None,
        call_id: Some("call-img".to_string()),
        name: None,
        namespace: None,
        output: FunctionCallOutputPayload {
            body: FunctionCallOutputBody::ContentItems(vec![
                FunctionCallOutputContentItem::InputText {
                    text: "x".repeat(10_000),
                },
                FunctionCallOutputContentItem::InputImage {
                    image_url: "data:image/png;base64,AAAA".to_string(),
                    detail: None,
                },
            ]),
            success: Some(true),
        },
        internal_chat_message_metadata_passthrough: None,
    });
    let empty_env = text_output_envelope(
        "call-empty",
        "Wall time: 0.1000 seconds\nOutput:".to_string(),
    );
    let mut envelopes = vec![image_env.clone(), empty_env];
    let tool_names = HashMap::from([("call-empty".to_string(), "mcp__srv__noop".to_string())]);

    apply_tool_result_persistence_for_turn_batch_with_limits(
        dir.path(),
        "sess-guard",
        &mut envelopes,
        &tool_names,
        TruncationPolicy::Tokens(10_000),
        /*default_per_tool_threshold*/ 1_000,
        /*per_turn_aggregate_limit*/ 2_000,
    )
    .await;

    assert_eq!(envelopes[0].item, image_env.item);
    let ResponseItem::FunctionCallOutput { output, .. } = &envelopes[1].item else {
        panic!("expected FunctionCallOutput");
    };
    assert_eq!(
        output.body.to_text().as_deref(),
        Some("Wall time: 0.1000 seconds\nOutput:\n(mcp__srv__noop completed with no output)")
    );
}

#[tokio::test]
async fn persist_disk_file_links_full_output_and_rejects_zero_byte_file() {
    let dir = tempdir().expect("tempdir");
    let empty_src = dir.path().join("proc-empty.output");
    tokio::fs::write(&empty_src, "").await.expect("write empty");
    assert_eq!(
        persist_disk_file_to_tool_results(dir.path(), "sess-disk", "call-empty", &empty_src).await,
        None
    );

    let src = dir.path().join("proc-1-call.output");
    let content = "alpha\nbeta\ngamma\n".repeat(500);
    tokio::fs::write(&src, &content).await.expect("write src");

    let persisted = persist_disk_file_to_tool_results(dir.path(), "sess-disk", "call-disk", &src)
        .await
        .expect("should persist");
    assert_eq!(persisted.original_size, content.len() as u64);
    assert!(persisted.preview_source.starts_with("alpha\nbeta\ngamma\n"));
    assert_eq!(
        tokio::fs::read_to_string(&persisted.path)
            .await
            .expect("read dest"),
        content
    );
}

#[test]
fn tool_result_path_avoids_sanitization_and_length_collisions() {
    let dir = tempdir().expect("tempdir");
    let p1 = tool_result_path(dir.path(), "s", "call:1", /*is_json*/ false);
    let p2 = tool_result_path(dir.path(), "s", "call/1", /*is_json*/ false);
    assert_ne!(p1, p2);

    let long_prefix = "a".repeat(70);
    let p3 = tool_result_path(
        dir.path(),
        "s",
        &format!("{long_prefix}-1"),
        /*is_json*/ false,
    );
    let p4 = tool_result_path(
        dir.path(),
        "s",
        &format!("{long_prefix}-2"),
        /*is_json*/ false,
    );
    assert_ne!(p3, p4);
}
