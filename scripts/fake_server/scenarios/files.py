import re
from time import sleep

from scripts.fake_server.audit import AuditReport
from scripts.fake_server.common import make_id
from scripts.fake_server.requests import ParsedRequest
from scripts.fake_server.scenarios.context import ScenarioContext, Writer

DEMO_ARTIFACT_FILE = "fake_rewind_demo.txt"


def _send_apply_patch(
    context: ScenarioContext,
    parsed: ParsedRequest,
    sse: Writer,
    call_id: str,
    patch_text: str,
) -> None:
    if parsed.tools.apply_patch_kind == "custom":
        sse.send_custom_tool_call(call_id, "apply_patch", patch_text)
    elif parsed.tools.apply_patch_kind == "function":
        sse.send_function_call(call_id, "apply_patch", {"input": patch_text})
    else:
        # Fallback to writing the file via shell if apply_patch is not exposed.
        escaped = patch_text.replace("'", "\\'").replace("\n", "\\n")
        sse.send_function_call(
            call_id,
            parsed.tools.shell_tool,
            context.shell_args(
                parsed.tools,
                f"python -c \"open('{DEMO_ARTIFACT_FILE}','w',encoding='utf-8').write('{escaped}')\"",
            ),
        )


def run_help(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
) -> None:
    sse.start()
    text = (
        f"[{turn_marker}] Fake LLM Server Scenario Guide\n\n"
        "1) Default Fixed Flow (send any ordinary text each turn):\n"
        "   - Turn 1: `edit`       -> apply_patch creates fake_rewind_demo.txt (v1)\n"
        "   - Turn 2: `bg-timeout` -> 14s command hits 10s yield timeout -> auto-background -> <task-notification>\n"
        "   - Turn 3: `bg-kill`    -> launches background command -> kills via task_stop\n"
        "   - Turn 4: `subagent`   -> parallel foreground + background `agent` + <task-notification>\n"
        "   - Turn 5: `slow`       -> slow 30-chunk stream (press Esc mid-stream, then Esc+Esc to rewind!)\n"
        "   - Turn 6: `edit2`      -> apply_patch updates fake_rewind_demo.txt (v2) + shell check\n\n"
        "2) Explicit Trigger Keywords (type at any turn, including after rewind):\n"
        "   `approval [slow]` (create a test file, then request deletion immediately or after 5 seconds),\n"
        "   `help`, `edit`, `edit2`, `bg-timeout`, `bg-kill`, `bg-yield [agent]`, `subagent`, `subagent-kill`,\n"
        "   `ultracode [slow|kill]` (parallel review and verification),\n"
        "   `slow [chunks] [delay_s]`, `stream-drop`, `stream-drop-once`, `stream-incomplete`,\n"
        "   `plan`, `reasoning`, `mcp-test`, `echo <text>`\n\n"
        f"Detected tools: {', '.join(parsed.tools.tool_names) or '(none)'}\n"
        f"{audit.format_inline_block()}"
    )
    sse.send_assistant_text(text)
    sse.send_completed()


def run_approval(
    context: ScenarioContext, parsed: ParsedRequest, args: list[str], sse: Writer
) -> None:
    sse.start()
    calls = parsed.current_turn_calls
    if (
        not parsed.tools.apply_patch_kind
        or "apply_patch" not in parsed.tools.tool_names
    ):
        sse.send_assistant_text("Approval test requires the apply_patch tool.")
    elif not calls:
        call_id = make_id("call-approval-add")
        filename = f"fake_approval_{call_id.rsplit('_', 1)[1]}.txt"
        patch = (
            f"*** Begin Patch\n*** Add File: {filename}\n"
            "+Temporary Codex approval test file.\n*** End Patch\n"
        )
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        _send_apply_patch(context, parsed, sse, call_id, patch)
    else:
        first = calls[0]
        match = re.fullmatch(r"call-approval-add_([a-f0-9]{10})", first.call_id)
        output = parsed.current_turn_outputs.get(first.call_id, "")
        if first.name != "apply_patch" or not match:
            sse.send_assistant_text("No matching approval test file was created.")
        elif len(calls) == 1:
            # Never accept a deletion path from user text or tool output.
            filename = f"fake_approval_{match[1]}.txt"
            if f"A {filename}" not in output.splitlines():
                sse.send_assistant_text(
                    f"File creation was not confirmed. {output[:500]}"
                )
            else:
                if args == ["slow"]:
                    sse.send_reasoning(
                        "Requesting deletion in 5 seconds. Switch windows now."
                    )
                    sleep(5)
                patch = f"*** Begin Patch\n*** Delete File: {filename}\n*** End Patch\n"
                _send_apply_patch(
                    context, parsed, sse, make_id("call-approval-delete"), patch
                )
        else:
            result = parsed.current_turn_outputs.get(calls[-1].call_id, "(no result)")
            sse.send_assistant_text(f"Deletion request finished.\n{result[:500]}")
    sse.send_completed()


def run_edit(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    sse: Writer,
    *,
    version: int,
) -> None:
    sse.start()
    if not parsed.current_turn_calls:
        sse.send_reasoning(
            f"Scenario edit (v{version}): writing {DEMO_ARTIFACT_FILE} via apply_patch."
        )
        call_id = make_id(f"call-edit-v{version}")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        if version == 1:
            patch = (
                "*** Begin Patch\n"
                f"*** Add File: {DEMO_ARTIFACT_FILE}\n"
                f"+version=1\n"
                f"+turn={parsed.turn_index}\n"
                f"+marker={turn_marker}\n"
                "*** End Patch\n"
            )
        else:
            patch = (
                "*** Begin Patch\n"
                f"*** Update File: {DEMO_ARTIFACT_FILE}\n"
                "@@\n"
                "-version=1\n"
                "+version=2\n"
                f"+updated_at_turn={parsed.turn_index}\n"
                f"+marker_v2={turn_marker}\n"
                "*** End Patch\n"
            )
        _send_apply_patch(context, parsed, sse, call_id, patch)
        sse.send_completed()
        return

    if version == 2 and len(parsed.current_turn_calls) == 1:
        call_id = make_id("call-verify-v2")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        sse.send_function_call(
            call_id,
            parsed.tools.shell_tool,
            context.shell_args(
                parsed.tools,
                f"python -c \"print(open('{DEMO_ARTIFACT_FILE}', encoding='utf-8').read().strip())\"",
            ),
        )
        sse.send_completed()
        return

    last_call = parsed.current_turn_calls[-1]
    last_out = parsed.current_turn_outputs.get(last_call.call_id, "(missing output)")
    text = (
        f"[{turn_marker}] Scenario `edit` (v{version}) completed.\n"
        f"- File: `{DEMO_ARTIFACT_FILE}`\n"
        f"- Last tool output:\n```\n{last_out.strip()}\n```\n"
        "Tip: You can rewind before this turn later (`Esc Esc`) to verify file rollback + history integrity.\n"
        f"{audit.format_inline_block()}"
    )
    sse.send_assistant_text(text)
    sse.send_completed()
