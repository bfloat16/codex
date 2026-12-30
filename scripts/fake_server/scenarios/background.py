import re

from scripts.fake_server.audit import AuditReport
from scripts.fake_server.common import make_id
from scripts.fake_server.requests import ParsedRequest
from scripts.fake_server.scenarios.context import ScenarioContext, Writer

SESSION_ID_PATTERNS = (
    re.compile(r"Process running with session ID\s+(\d+)", re.IGNORECASE),
    re.compile(r'"session_id"\s*:\s*(\d+)'),
    re.compile(r"session_id\s*[:=]\s*(\d+)", re.IGNORECASE),
)


def extract_session_id(output_text: str) -> str | None:
    for pattern in SESSION_ID_PATTERNS:
        match = pattern.search(output_text)
        if match:
            return match.group(1)
    return None


def run_bg_yield(context: ScenarioContext, parsed: ParsedRequest, sse: Writer) -> None:
    """Launch once, wait in this turn, and only report the actual completion."""
    sse.start()
    calls = parsed.current_turn_calls
    if "yield" not in parsed.tools.tool_names:
        sse.send_assistant_text("Background waiting unavailable")
    elif not calls and parsed.latest_prompt == "bg-yield agent":
        sse.send_function_call(
            make_id("call-agent"),
            "agent",
            {
                "description": "Check background agent delivery",
                "prompt": "[FAKE_SUBAGENT:bg] Run the check and report back.",
                "run_in_background": True,
            },
        )
    elif not calls:
        args = context.shell_args(
            parsed.tools,
            'python -c "import time; time.sleep(2)"',
            run_in_background=True,
        )
        sse.send_function_call(make_id("call-job"), parsed.tools.shell_tool, args)
    elif parsed.current_turn_notifications:
        sse.send_assistant_text("Background report received")
    elif len(calls) == 1:
        sse.send_function_call(make_id("call-yield"), "yield", {})
    else:
        sse.send_assistant_text("Wait returned without a report")
    sse.send_completed()


def run_bg_timeout(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    # Step 3: woken up by <task-notification> after the backgrounded command completes.
    if parsed.current_turn_notifications:
        notif = parsed.current_turn_notifications[-1].strip()
        text = (
            f"[{turn_marker}] Scenario `bg-timeout`: received `<task-notification>` wakeup!\n"
            f"Background command finished and was delivered back into session history:\n"
            f"```\n{notif[:600]}\n```\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_assistant_text(text)
        sse.send_completed()
        return

    # Step 1: run a long command (~14s) with yield_time_ms=10000 so Codex auto-backgrounds it.
    if not parsed.current_turn_calls:
        sleep_s = max(context.config.bg_sleep_seconds, 12)
        sse.send_reasoning(
            f"Scenario bg-timeout: running {sleep_s}s command with 10000ms yield timeout to trigger auto-backgrounding."
        )
        call_id = make_id("call-bg-timeout")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        cmd = (
            f'python -c "import time; '
            f"[print('bg-timeout-tick', i, flush=True) or time.sleep(1) for i in range(1, {sleep_s + 1})]; "
            f"print('bg-timeout-done', flush=True)\""
        )
        sse.send_function_call(
            call_id,
            parsed.tools.shell_tool,
            context.shell_args(parsed.tools, cmd, yield_time_ms=10000),
        )
        sse.send_completed()
        return

    # Step 2: command timed out and returned background session_id -> end turn and wait for <task-notification>.
    first_call = parsed.current_turn_calls[-1]
    out = parsed.current_turn_outputs.get(first_call.call_id, "")
    sid = extract_session_id(out)
    if sid is not None:
        text = (
            f"[{turn_marker}] Scenario `bg-timeout`: command exceeded 10s yield timeout and was auto-backgrounded "
            f"(session ID `{sid}`).\n"
            "Ending this turn cleanly so Codex can wake me automatically via `<task-notification>` in a few seconds.\n"
            f"{audit.format_inline_block()}"
        )
    else:
        text = (
            f"[{turn_marker}] Scenario `bg-timeout`: command finished inline (no background session ID detected).\n"
            f"```\n{out.strip()[:400]}\n```\n"
            f"{audit.format_inline_block()}"
        )
    sse.send_assistant_text(text)
    sse.send_completed()


def run_bg_kill(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    # Step 1: start a long background command immediately.
    if not parsed.current_turn_calls:
        sse.send_reasoning(
            "Scenario bg-kill: launching a 120s background command to terminate via task_stop."
        )
        call_id = make_id("call-bg-start")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        cmd = "python -c \"import time; print('bg-kill-target-started', flush=True); time.sleep(120)\""
        sse.send_function_call(
            call_id,
            parsed.tools.shell_tool,
            context.shell_args(parsed.tools, cmd, run_in_background=True),
        )
        sse.send_completed()
        return

    # Step 2: extract session_id and kill it via task_stop.
    if len(parsed.current_turn_calls) == 1:
        start_call = parsed.current_turn_calls[0]
        start_out = parsed.current_turn_outputs.get(start_call.call_id, "")
        sid = extract_session_id(start_out)
        if sid and parsed.tools.has_task_stop:
            sse.send_reasoning(
                f"Killing background terminal session ID {sid} via task_stop."
            )
            stop_call_id = make_id("call-task-stop")
            context.auditor.record_emitted_marker(
                parsed.session_key, parsed.turn_index, stop_call_id
            )
            sse.send_function_call(stop_call_id, "task_stop", {"task_id": sid})
            sse.send_completed()
            return
        text = (
            f"[{turn_marker}] Scenario `bg-kill`: could not call `task_stop` "
            f"(session_id={sid}, has_task_stop={parsed.tools.has_task_stop}).\n"
            f"Start output:\n```\n{start_out.strip()[:400]}\n```\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_assistant_text(text)
        sse.send_completed()
        return

    # Step 3: confirm kill result.
    stop_call = parsed.current_turn_calls[-1]
    stop_out = parsed.current_turn_outputs.get(stop_call.call_id, "")
    text = (
        f"[{turn_marker}] Scenario `bg-kill` completed: background command terminated via `task_stop`.\n"
        f"```\n{stop_out.strip()}\n```\n"
        f"{audit.format_inline_block()}"
    )
    sse.send_assistant_text(text)
    sse.send_completed()
