#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use anyhow::Context;
use anyhow::Result;
use codex_protocol::models::PermissionProfile;
use codex_utils_output_truncation::persisted::MAX_TOOL_RESULTS_PER_MESSAGE_CHARS;
use codex_utils_output_truncation::persisted::PERSISTED_OUTPUT_CLOSING_TAG;
use codex_utils_output_truncation::persisted::PERSISTED_OUTPUT_TAG;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use serde_json::json;

fn generate_lines_content(prefix: &str, count: usize) -> String {
    (1..=count)
        .map(|i| format!("{prefix}-{i:04}: sample payload text for persistence test\n"))
        .collect()
}

fn extract_saved_path(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.split_once("Full output saved to: ")
            .map(|(_, p)| p.trim().to_string())
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_exec_command_large_output_persists_to_tool_results_and_returns_preview()
-> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let fixture = test_codex().build(&server).await?;

    let call_id = "call-large-exec";
    // ~2,000 lines * ~50 bytes ~= 100 KB: exceeds 30 KB bash threshold while staying under 1 MiB.
    let expected = generate_lines_content("row", /*count*/ 2_000);
    tokio::fs::write(fixture.cwd_path().join("large.txt"), &expected).await?;
    let args = json!({
        "cmd": "cat large.txt",
        "yield_time_ms": 10_000,
    });

    mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_function_call(call_id, "exec_command", &serde_json::to_string(&args)?),
            ev_completed("resp-1"),
        ]),
    )
    .await;
    let second_mock = mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("msg-1", "done"),
            ev_completed("resp-2"),
        ]),
    )
    .await;

    fixture
        .submit_turn_with_permission_profile(
            "run a large output command",
            PermissionProfile::Disabled,
        )
        .await?;

    let output = second_mock
        .single_request()
        .function_call_output_text(call_id)
        .context("function_call_output present")?;

    assert!(
        output.contains(PERSISTED_OUTPUT_TAG),
        "expected persisted-output block, got:\n{output}"
    );
    assert!(
        output.contains("Preview (first 2 KB):"),
        "expected 2 KB preview header, got:\n{output}"
    );
    assert!(
        output.contains("row-0001: sample payload text"),
        "expected first line in preview, got:\n{output}"
    );
    assert!(
        output.trim_end().ends_with(PERSISTED_OUTPUT_CLOSING_TAG),
        "expected closing tag, got:\n{output}"
    );

    let saved_path = extract_saved_path(&output).context("missing saved path in output")?;
    assert!(
        saved_path.contains("tool-results"),
        "expected file under tool-results/, got: {saved_path}"
    );
    let full_disk = tokio::fs::read_to_string(Path::new(&saved_path)).await?;
    assert!(full_disk.contains("row-0001: sample payload text"));
    assert!(full_disk.contains("row-2000: sample payload text"));

    // Transient proc-*.output file in the parent task dir should be cleaned up.
    let task_dir = Path::new(&saved_path)
        .parent()
        .and_then(Path::parent)
        .context("task dir parent")?;
    let mut entries = tokio::fs::read_dir(task_dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(
            !name.ends_with(".output"),
            "unexpected leftover transient output file: {name}"
        );
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_exec_commands_exceeding_per_turn_budget_persist_largest_outputs() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let fixture = test_codex().build(&server).await?;

    // 8 parallel commands * ~520 lines * ~54 bytes ~= 28 KB each (each under 30 KB limit),
    // totaling ~224 KB > 200 KB per-turn aggregate budget.
    let mut events = vec![ev_response_created("resp-1")];
    let call_ids: Vec<String> = (1..=8).map(|i| format!("call-parallel-{i}")).collect();
    for (idx, call_id) in call_ids.iter().enumerate() {
        let filename = format!("parallel_{idx}.txt");
        let content = generate_lines_content(&format!("p{}", idx + 1), /*count*/ 520);
        tokio::fs::write(fixture.cwd_path().join(&filename), &content).await?;
        let args = json!({
            "cmd": format!("cat {filename}"),
            "yield_time_ms": 10_000,
        });
        events.push(ev_function_call(
            call_id,
            "exec_command",
            &serde_json::to_string(&args)?,
        ));
    }
    events.push(ev_completed("resp-1"));

    mount_sse_once(&server, sse(events)).await;
    let second_mock = mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("msg-1", "done"),
            ev_completed("resp-2"),
        ]),
    )
    .await;

    fixture
        .submit_turn_with_permission_profile(
            "run 8 parallel medium commands",
            PermissionProfile::Disabled,
        )
        .await?;

    let req = second_mock.single_request();
    let mut persisted_count = 0usize;
    let mut total_model_bytes = 0usize;
    for call_id in &call_ids {
        let output = req
            .function_call_output_text(call_id)
            .with_context(|| format!("missing output for {call_id}"))?;
        total_model_bytes += output.len();
        if output.contains(PERSISTED_OUTPUT_TAG) {
            persisted_count += 1;
            let saved_path = extract_saved_path(&output).context("missing saved path")?;
            let disk_text = tokio::fs::read_to_string(Path::new(&saved_path)).await?;
            assert!(
                disk_text.len() > 20_000,
                "expected full output saved to disk, got {} bytes",
                disk_text.len()
            );
        }
    }

    assert!(
        persisted_count >= 1,
        "expected at least one parallel output to be persisted under 200K turn budget (total={total_model_bytes})"
    );
    assert!(
        total_model_bytes <= MAX_TOOL_RESULTS_PER_MESSAGE_CHARS + 4_096,
        "expected aggregate turn outputs within budget, got {total_model_bytes} bytes"
    );

    Ok(())
}
