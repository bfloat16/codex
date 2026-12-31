"""Exercise the real QuickJS driver and agent threads without invoking a shell."""

import re

from scripts.fake_server.common import make_id
from scripts.fake_server.requests import ParsedRequest, extract_text_from_content
from scripts.fake_server.scenarios.context import ScenarioContext, Writer

SCRIPT = """\
export const meta = {
  name: 'fake-review',
  description: 'Check the parser and tests, then verify the combined report',
  phases: [{title: 'Review'}, {title: 'Verify'}]
}
phase('Review')
log('Checking two areas in parallel')
const reports = await parallel(['parser', 'tests'].map(area => () =>
  agent(`[FAKE_SUBAGENT:review-${area}${args.slow ? '-slow' : ''}] Inspect ${area}`,
        {label: `Check ${area}`})))
phase('Verify')
log('Verifying the combined report')
return await agent(`[FAKE_SUBAGENT:review-verify] Verify ${JSON.stringify(reports)}`,
                   {label: 'Verify findings'})
"""


def ultracode_enabled(parsed: ParsedRequest) -> bool:
    if not parsed.user_turns:
        return False
    start = parsed.user_turns[-1][0] + 1
    return any(
        item.get("role") == "user"
        and extract_text_from_content(item.get("content", item.get("text")))
        .lstrip()
        .startswith('<codex_internal_context source="ultracode">')
        for item in parsed.input_items[start:]
    )


def review_agent(tag: str, prompt: str, sse: Writer) -> None:
    if tag == "review-verify":
        if prompt.endswith('["parser-ok","tests-ok"]'):
            sse.send_assistant_text("Verified parser and tests")
        else:
            sse.send_assistant_text("Incomplete review")
    else:
        area = tag.removeprefix("review-").removesuffix("-slow")
        sse.send_reasoning(f"Reviewing {area}")
        if tag.endswith("-slow"):
            sse.stream_assistant_chunks(
                list(f"{area}-ok"), delay_s=2.0, finish_item=True
            )
        else:
            sse.send_assistant_text(f"{area}-ok", delay_s=0.05)
    sse.send_completed()


def run_ultracode(
    context: ScenarioContext, parsed: ParsedRequest, args: list[str], sse: Writer
) -> None:
    sse.start()
    calls = parsed.current_turn_calls
    kill = args[:1] == ["kill"]
    required = {"workflow", "yield"}
    if kill:
        required.add("task_stop")
    missing = required.difference(parsed.tools.tool_names)
    if missing:
        sse.send_assistant_text(
            f"Ultracode unavailable. Missing {', '.join(sorted(missing))}"
        )
    elif not calls:
        call_id = make_id("call-workflow")
        context.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, call_id
        )
        sse.send_reasoning("Running parallel reviews followed by verification.")
        sse.send_function_call(
            call_id,
            "workflow",
            {"script": SCRIPT, "args": {"slow": kill or args[:1] == ["slow"]}},
        )
    else:
        launch = calls[0]
        output = parsed.current_turn_outputs.get(launch.call_id, "")
        task = re.search(r"\bwf-[0-9a-f-]+\b", output)
        notice = next(
            (
                text
                for text in parsed.current_turn_notifications
                if f"<tool-use-id>{launch.call_id}</tool-use-id>" in text
            ),
            None,
        )
        if notice:
            sse.send_assistant_text(f"Ultracode report received\n{notice[:1000]}")
        elif not task:
            sse.send_assistant_text(f"Workflow did not start. {output[:500]}")
        elif kill and len(calls) == 1:
            sse.send_function_call(
                make_id("call-stop"), "task_stop", {"task_id": task[0]}
            )
        elif calls[-1].name != "yield":
            sse.send_function_call(make_id("call-yield"), "yield", {})
        else:
            sse.send_assistant_text(f"Workflow {task[0]} yielded without a report.")
    sse.send_completed()
