from scripts.fake_server.audit import AuditReport
from scripts.fake_server.common import make_id
from scripts.fake_server.requests import ParsedRequest
from scripts.fake_server.scenarios.context import ScenarioContext, Writer


def run_plan(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    if not parsed.current_turn_calls and parsed.tools.has_update_plan:
        call_id = make_id("call-plan")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        sse.send_function_call(
            call_id,
            "update_plan",
            {
                "explanation": "Fake LLM plan demonstration",
                "plan": [
                    {"step": "Verify basic tool execution", "status": "completed"},
                    {
                        "step": "Test background command and subagents",
                        "status": "in_progress",
                    },
                    {
                        "step": "Test mid-stream interrupt and rewind",
                        "status": "pending",
                    },
                ],
            },
        )
        sse.send_completed()
        return

    sse.send_assistant_text(
        f"[{turn_marker}] Scenario `plan` completed.\n{audit.format_inline_block()}"
    )
    sse.send_completed()


def run_reasoning(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    if not parsed.current_turn_calls:
        sse.send_reasoning(
            f"Scenario reasoning ({parsed.reasoning_mode}) turn={parsed.turn_index} step=1"
        )
        if parsed.reasoning_mode == "anthropic_encrypted":
            sse.send_redacted_reasoning(f"redacted turn={parsed.turn_index} step=1")
        call_id = make_id("call-reasoning")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        sse.send_function_call(
            call_id,
            parsed.tools.shell_tool,
            context.shell_args(
                parsed.tools,
                "python -c \"print('reasoning-roundtrip-ok')\"",
            ),
        )
        sse.send_completed()
        return

    if parsed.reasoning_mode == "openai_unencrypted":
        # Also exercise open-source Responses items that omit `summary` and use type="text".
        sse.send_reasoning(
            f"Scenario reasoning ({parsed.reasoning_mode}) turn={parsed.turn_index} step=2",
            content_type="text",
            omit_summary=True,
        )
    elif parsed.reasoning_mode == "anthropic_encrypted":
        # Also exercise empty-text signed thinking blocks (Claude 4 adaptive thinking).
        sse.send_reasoning("")
    else:
        sse.send_reasoning(
            f"Scenario reasoning ({parsed.reasoning_mode}) turn={parsed.turn_index} step=2"
        )

    last_call = parsed.current_turn_calls[-1]
    last_out = parsed.current_turn_outputs.get(last_call.call_id, "").strip()
    text = (
        f"[{turn_marker}] Scenario `reasoning` ({parsed.reasoning_mode}) completed.\n"
        f"- Tool output: `{last_out}`\n"
        f"{audit.format_inline_block()}"
    )
    sse.send_assistant_text(text)
    sse.send_completed()


def run_echo(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    sse.send_reasoning(
        f"Echo reasoning ({parsed.reasoning_mode}) turn={parsed.turn_index}"
    )
    text = (
        f"[{turn_marker}] Echo (turn #{parsed.turn_index}): {parsed.latest_prompt}\n"
        f"{audit.format_inline_block()}"
    )
    sse.send_assistant_text(text)
    sse.send_completed()
