import re

from scripts.fake_server.audit import AuditReport
from scripts.fake_server.common import make_id
from scripts.fake_server.requests import ParsedRequest
from scripts.fake_server.scenarios.context import ScenarioContext, Writer

AGENT_ID_PATTERNS = (
    re.compile(r"agentId:\s*([0-9a-fA-F-]{8,})"),
    re.compile(r'"agent_id"\s*:\s*"([^"]+)"'),
)


def extract_agent_id(output_text: str) -> str | None:
    for pattern in AGENT_ID_PATTERNS:
        match = pattern.search(output_text)
        if match:
            return match.group(1)
    return None


def run_subagent(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    if not parsed.tools.has_agent:
        sse.send_assistant_text(
            f"[{turn_marker}] Scenario `subagent`: `agent` tool is not exposed in this session's tool list.\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_completed()
        return

    # Step 3: background subagent completed -> <task-notification>.
    if parsed.current_turn_notifications:
        notif = parsed.current_turn_notifications[-1].strip()
        text = (
            f"[{turn_marker}] Scenario `subagent`: received background subagent `<task-notification>`!\n"
            f"```\n{notif[:700]}\n```\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_assistant_text(text)
        sse.send_completed()
        return

    # Step 1: spawn 1 foreground subagent + 1 background subagent in parallel.
    if not parsed.current_turn_calls:
        sse.send_reasoning(
            "Scenario subagent: dispatching foreground `inspector` and background `bg-worker` in parallel."
        )
        fg_call_id = make_id("call-agent-fg")
        bg_call_id = make_id("call-agent-bg")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, fg_call_id
        )
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, bg_call_id
        )
        sse.send_function_call(
            fg_call_id,
            "agent",
            {
                "name": "inspector",
                "description": "Run foreground verification check",
                "prompt": "[FAKE_SUBAGENT:fg] Run a quick verification command and report back.",
                "subagent_type": "general-purpose",
                "run_in_background": False,
            },
        )
        sse.send_function_call(
            bg_call_id,
            "agent",
            {
                "name": "bg-worker",
                "description": "Run background async worker",
                "prompt": "[FAKE_SUBAGENT:bg] Run a 3-second async check and report back.",
                "subagent_type": "general-purpose",
                "run_in_background": True,
            },
        )
        sse.send_completed()
        return

    # Step 2: summarize foreground output and wait for background subagent notification.
    summaries: list[str] = []
    for call in parsed.current_turn_calls:
        out = parsed.current_turn_outputs.get(call.call_id, "").strip()
        summaries.append(f"- `{call.name}` ({call.call_id}):\n  {out[:300]}")
    text = (
        f"[{turn_marker}] Scenario `subagent`: foreground subagent finished and background subagent launched.\n"
        + "\n".join(summaries)
        + "\nWaiting for background subagent `<task-notification>`...\n"
        + audit.format_inline_block()
    )
    sse.send_assistant_text(text)
    sse.send_completed()


def run_subagent_kill(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    if not parsed.tools.has_agent or not parsed.tools.has_task_stop:
        sse.send_assistant_text(
            f"[{turn_marker}] Scenario `subagent-kill` requires both `agent` and `task_stop` tools.\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_completed()
        return

    if not parsed.current_turn_calls:
        sse.send_reasoning(
            "Scenario subagent-kill: launching slow background subagent `long-worker`."
        )
        call_id = make_id("call-agent-slow")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        sse.send_function_call(
            call_id,
            "agent",
            {
                "name": "long-worker",
                "description": "Long streaming subagent to cancel",
                "prompt": "[FAKE_SUBAGENT:slow] Stream slowly until stopped.",
                "subagent_type": "general-purpose",
                "run_in_background": True,
            },
        )
        sse.send_completed()
        return

    if len(parsed.current_turn_calls) == 1:
        start_out = parsed.current_turn_outputs.get(
            parsed.current_turn_calls[0].call_id, ""
        )
        target = extract_agent_id(start_out) or "long-worker"
        sse.send_reasoning(
            f"Stopping running background subagent `{target}` via task_stop."
        )
        stop_id = make_id("call-stop-subagent")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, stop_id
        )
        sse.send_function_call(stop_id, "task_stop", {"task_id": target})
        sse.send_completed()
        return

    stop_out = parsed.current_turn_outputs.get(
        parsed.current_turn_calls[-1].call_id, ""
    )
    text = (
        f"[{turn_marker}] Scenario `subagent-kill` completed.\n"
        f"```\n{stop_out.strip()}\n```\n"
        f"{audit.format_inline_block()}"
    )
    sse.send_assistant_text(text)
    sse.send_completed()
