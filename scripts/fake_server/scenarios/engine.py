import uuid

from scripts.fake_server.audit import AuditReport
from scripts.fake_server.claude import web_test_enabled
from scripts.fake_server.common import make_id, utc_now
from scripts.fake_server.messages import AnthropicSseWriter
from scripts.fake_server.requests import ParsedRequest
from scripts.fake_server.scenarios.agents import run_subagent, run_subagent_kill
from scripts.fake_server.scenarios.background import (
    run_bg_kill,
    run_bg_timeout,
    run_bg_yield,
)
from scripts.fake_server.scenarios.context import ScenarioContext, Writer
from scripts.fake_server.scenarios.conversation import run_echo, run_plan, run_reasoning
from scripts.fake_server.scenarios.files import run_approval, run_edit, run_help
from scripts.fake_server.scenarios.streaming import (
    run_slow_stream,
    run_stream_drop,
    run_stream_incomplete,
)
from scripts.fake_server.scenarios.ultracode import (
    review_agent,
    run_ultracode,
    ultracode_enabled,
)

FIXED_FLOW_SCENARIOS = [
    "edit",
    "bg-timeout",
    "bg-kill",
    "subagent",
    "slow",
    "edit2",
]


class ScenarioEngine(ScenarioContext):
    def select_scenario(self, parsed: ParsedRequest) -> tuple[str, list[str]]:
        prompt = parsed.latest_prompt.strip()
        # A mid-turn summary can replace the whole user turn. Do not restart
        # the demonstration workflow and run a file edit on that continuation.
        if not prompt and any(
            item.get("type") == "compaction" for item in parsed.input_items
        ):
            return "echo", []
        if parsed.api_style == "anthropic_style" and web_test_enabled(
            parsed.raw_body, prompt
        ):
            return "web-test", []
        lower = prompt.lower()
        tokens = prompt.split()
        first = tokens[0].lower().lstrip("/") if tokens else ""

        explicit_aliases: dict[str, str] = {
            "help": "help",
            "edit": "edit",
            "edit1": "edit",
            "edit2": "edit2",
            "patch": "edit",
            "approval": "approval",
            "bg-timeout": "bg-timeout",
            "timeout": "bg-timeout",
            "long": "bg-timeout",
            "bg-kill": "bg-kill",
            "kill": "bg-kill",
            "subagent": "subagent",
            "subagents": "subagent",
            "agents": "subagent",
            "subagent-kill": "subagent-kill",
            "ultracode": "ultracode",
            "slow": "slow",
            "interrupt": "slow",
            "stream-drop": "stream-drop",
            "drop": "stream-drop",
            "stream-drop-once": "stream-drop-once",
            "stream-incomplete": "stream-incomplete",
            "stream-refusal": "stream-refusal",
            "stream-context-full": "stream-context-full",
            "incomplete": "stream-incomplete",
            "plan": "plan",
            "reasoning": "reasoning",
            "thinking": "reasoning",
            "mcp-test": "mcp-test",
            "bg-yield": "bg-yield",
            "echo": "echo",
        }
        if first in explicit_aliases:
            return explicit_aliases[first], tokens[1:]
        if ultracode_enabled(parsed):
            return "ultracode", []

        # Also support Chinese / descriptive prompt keywords naturally.
        if "打断" in lower or "中断" in lower or "流式" in lower:
            if "断流" in lower or "drop" in lower:
                return "stream-drop", []
            return "slow", []
        if "subagent" in lower or "子代理" in lower or "多代理" in lower:
            if "kill" in lower or "停止" in lower or "杀" in lower:
                return "subagent-kill", []
            return "subagent", []
        if "kill" in lower or "杀" in lower or "终止" in lower:
            return "bg-kill", []
        if "超时" in lower or "后台" in lower or "长程" in lower:
            return "bg-timeout", []

        # Default fixed-flow playlist indexed by user_turn (1-based).
        idx = (max(parsed.turn_index, 1) - 1) % len(FIXED_FLOW_SCENARIOS)
        return FIXED_FLOW_SCENARIOS[idx], []

    def handle_subagent(self, parsed: ParsedRequest, sse: Writer) -> None:
        tag = parsed.subagent_tag or "fg"
        sse.start()
        if tag.startswith("review-"):
            review_agent(tag, parsed.latest_prompt, sse)
            return
        if tag == "fg":
            if not parsed.current_turn_calls:
                sse.send_reasoning(
                    "Foreground subagent running a quick verification command."
                )
                call_id = make_id("call-sub-fg")
                sse.send_function_call(
                    call_id,
                    parsed.tools.shell_tool,
                    self.shell_args(
                        parsed.tools,
                        "python -c \"print('subagent-fg-ok')\"",
                    ),
                )
                sse.send_completed()
                return
            out = next(iter(parsed.current_turn_outputs.values()), "(no output)")
            sse.send_assistant_text(
                f"[Subagent FG Report] Command finished successfully.\nCaptured output:\n{out.strip()}",
                delay_s=0.01,
            )
            sse.send_completed()
            return

        if tag == "bg":
            if not parsed.current_turn_calls:
                sse.send_reasoning(
                    "Background subagent sleeping 3s before returning report."
                )
                call_id = make_id("call-sub-bg")
                sse.send_function_call(
                    call_id,
                    parsed.tools.shell_tool,
                    self.shell_args(
                        parsed.tools,
                        "python -c \"import time; time.sleep(3); print('subagent-bg-ok')\"",
                    ),
                )
                sse.send_completed()
                return
            out = next(iter(parsed.current_turn_outputs.values()), "(no output)")
            sse.send_assistant_text(
                f"[Subagent BG Report] Async background subagent completed.\nCaptured output:\n{out.strip()}",
                delay_s=0.01,
            )
            sse.send_completed()
            return

        if tag == "slow":
            sse.send_reasoning(
                "Long-running subagent streaming slowly so parent can test task_stop."
            )
            chunks = [f"[subagent-slow chunk {i:02d}/40]\n" for i in range(1, 41)]
            sse.stream_assistant_chunks(chunks, delay_s=0.5, finish_item=True)
            sse.send_completed()
            return

        sse.send_assistant_text(
            f"[Subagent:{tag}] Echo: {parsed.latest_prompt}", delay_s=0.01
        )
        sse.send_completed()

    def handle_main(
        self, parsed: ParsedRequest, audit: AuditReport, sse: Writer
    ) -> None:
        scenario, extra_args = self.select_scenario(parsed)
        turn_marker = f"FAKE_TURN_{parsed.turn_index}_{uuid.uuid4().hex[:6]}"
        self.auditor.record_emitted_marker(
            parsed.session_key, parsed.turn_index, turn_marker
        )

        print(
            f"[{utc_now()}] req=#{parsed.req_num} api={parsed.api_style} session={parsed.session_key} "
            f"turn={parsed.turn_index} scenario={scenario} "
            f"calls={len(parsed.current_turn_calls)} "
            f"notifs={len(parsed.current_turn_notifications)} "
            f"aborts={len(parsed.current_turn_aborts)} "
            f"rewind={audit.rewind_detected} audit={'PASS' if audit.passed else 'FAIL'}",
            flush=True,
        )

        if isinstance(sse, AnthropicSseWriter) and scenario == "web-test":
            sse.send_web_search()
        elif isinstance(sse, AnthropicSseWriter) and scenario in (
            "stream-refusal",
            "stream-context-full",
        ):
            sse.start()
            reason = (
                "refusal"
                if scenario == "stream-refusal"
                else "model_context_window_exceeded"
            )
            sse.send_completed(stop_reason=reason)
        elif scenario == "mcp-test":
            sse.start()
            calls = parsed.current_turn_calls
            if calls and calls[-1].name != "tool_search":
                sse.send_assistant_text(
                    parsed.current_turn_outputs.get(calls[-1].call_id)
                    or "missing result"
                )
            else:
                sse.send_mcp_probe(search=not calls)
            sse.send_completed()
        elif scenario == "help":
            run_help(self, parsed, audit, turn_marker, sse)
        elif scenario == "approval":
            run_approval(self, parsed, extra_args, sse)
        elif scenario == "edit":
            run_edit(self, parsed, audit, turn_marker, sse, version=1)
        elif scenario == "edit2":
            run_edit(self, parsed, audit, turn_marker, sse, version=2)
        elif scenario == "bg-timeout":
            run_bg_timeout(self, parsed, audit, turn_marker, sse)
        elif scenario == "bg-yield":
            run_bg_yield(self, parsed, sse)
        elif scenario == "ultracode":
            run_ultracode(self, parsed, extra_args, sse)
        elif scenario == "bg-kill":
            run_bg_kill(self, parsed, audit, turn_marker, sse)
        elif scenario == "subagent":
            run_subagent(self, parsed, audit, turn_marker, sse)
        elif scenario == "subagent-kill":
            run_subagent_kill(self, parsed, audit, turn_marker, sse)
        elif scenario == "slow":
            run_slow_stream(self, parsed, audit, turn_marker, extra_args, sse)
        elif scenario == "stream-drop":
            run_stream_drop(self, parsed, audit, sse, drop_once=False)
        elif scenario == "stream-drop-once":
            run_stream_drop(self, parsed, audit, sse, drop_once=True)
        elif scenario == "stream-incomplete":
            run_stream_incomplete(self, parsed, sse)
        elif scenario == "plan":
            run_plan(self, parsed, audit, turn_marker, sse)
        elif scenario == "reasoning":
            run_reasoning(self, parsed, audit, turn_marker, sse)
        else:
            run_echo(self, parsed, audit, turn_marker, sse)
