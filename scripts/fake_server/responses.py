import json
import re
import time
from http import HTTPStatus
from typing import Any

from scripts.fake_server.common import make_id
from scripts.fake_server.config import DEFAULT_MODEL
from scripts.fake_server.reasoning import encrypt_openai_reasoning
from scripts.fake_server.requests import (
    ParsedRequest,
    ToolCallRecord,
    detect_tool_capabilities,
    extract_text_from_content,
    is_contextual_user_text,
)
from scripts.fake_server.writers import ResponseWriter


def parse_request(
    req_num: int,
    headers: dict[str, str],
    body: dict[str, Any],
    *,
    reasoning_mode: str = "openai_encrypted",
    reasoning_encrypted: bool = True,
    estimated_input_tokens: int = 128,
) -> ParsedRequest:
    raw_input = body.get("input")
    if isinstance(raw_input, str):
        raw_input = [{"role": "user", "content": raw_input}]
    items = (
        [
            {"type": "message", **item} if "role" in item else item
            for item in raw_input
            if isinstance(item, dict)
        ]
        if isinstance(raw_input, list)
        else []
    )

    user_turns: list[tuple[int, str]] = []
    subagent_tag: str | None = None
    all_call_ids: set[str] = set()
    all_output_ids: set[str] = set()
    item_counts: dict[str, int] = {}
    replayed_reasoning: list[dict[str, Any]] = []
    raw_include = body.get("include")
    include = (
        [str(v) for v in raw_include if isinstance(v, str)]
        if isinstance(raw_include, list)
        else []
    )

    for idx, item in enumerate(items):
        item_type = str(item.get("type", "unknown"))
        role = item.get("role")
        count_key = f"{item_type}:{role}" if role else item_type
        item_counts[count_key] = item_counts.get(count_key, 0) + 1

        if item_type == "message" and role == "user":
            text = extract_text_from_content(item.get("content"))
            tag_match = re.search(r"\[FAKE_SUBAGENT:([a-zA-Z0-9_-]+)\]", text)
            if tag_match:
                subagent_tag = tag_match.group(1)
            if not is_contextual_user_text(text):
                user_turns.append((idx, text.strip()))
        elif item_type == "reasoning":
            replayed_reasoning.append(item)
        elif item_type in ("function_call", "custom_tool_call", "tool_search_call"):
            call_id = item.get("call_id")
            if isinstance(call_id, str) and call_id:
                all_call_ids.add(call_id)
        elif item_type in (
            "function_call_output",
            "custom_tool_call_output",
            "tool_search_output",
        ):
            call_id = item.get("call_id")
            if isinstance(call_id, str) and call_id:
                all_output_ids.add(call_id)

    turn_start = user_turns[-1][0] + 1 if user_turns else 0
    current_turn_calls: list[ToolCallRecord] = []
    current_turn_outputs: dict[str, str] = {}
    current_turn_notifications: list[str] = []
    current_turn_aborts: list[str] = []

    for item in items[turn_start:]:
        item_type = item.get("type")
        role = item.get("role")
        if item_type in ("function_call", "tool_search_call"):
            current_turn_calls.append(
                ToolCallRecord(
                    kind="function_call",
                    name=str(item.get("name", "tool_search")),
                    call_id=str(item.get("call_id", "")),
                    payload=str(item.get("arguments", "")),
                )
            )
        elif item_type == "custom_tool_call":
            current_turn_calls.append(
                ToolCallRecord(
                    kind="custom_tool_call",
                    name=str(item.get("name", "")),
                    call_id=str(item.get("call_id", "")),
                    payload=str(item.get("input", "")),
                )
            )
        elif item_type in (
            "function_call_output",
            "custom_tool_call_output",
            "tool_search_output",
        ):
            call_id = str(item.get("call_id", ""))
            output_text = extract_text_from_content(item.get("output"))
            if call_id:
                current_turn_outputs[call_id] = output_text
        elif item_type == "message" and role == "user":
            text = extract_text_from_content(item.get("content"))
            if "<task-notification>" in text:
                current_turn_notifications.append(text)
            if "<turn_aborted>" in text:
                current_turn_aborts.append(text)

    session_key = (
        headers.get("session_id")
        or body.get("prompt_cache_key")
        or ("subagent" if subagent_tag else "main")
    )
    if not isinstance(session_key, str) or not session_key:
        session_key = "main"

    return ParsedRequest(
        req_num=req_num,
        session_key=session_key,
        model=str(body.get("model", DEFAULT_MODEL)),
        raw_body=body,
        input_items=items,
        tools=detect_tool_capabilities(body),
        user_turns=user_turns,
        subagent_tag=subagent_tag,
        current_turn_calls=current_turn_calls,
        current_turn_outputs=current_turn_outputs,
        current_turn_notifications=current_turn_notifications,
        current_turn_aborts=current_turn_aborts,
        all_call_ids=all_call_ids,
        all_output_ids=all_output_ids,
        item_counts=item_counts,
        api_style="openai_style",
        reasoning_mode=reasoning_mode,
        reasoning_encrypted=reasoning_encrypted,
        include=include,
        replayed_reasoning=replayed_reasoning,
        estimated_input_tokens=estimated_input_tokens,
    )


def openai_usage(input_tokens: int, output_tokens: int, reasoning: int = 0) -> dict:
    return {
        "input_tokens": input_tokens,
        "input_tokens_details": {
            "cached_tokens": input_tokens // 2,
            "cache_write_tokens": 0,
        },
        "output_tokens": output_tokens,
        "output_tokens_details": {"reasoning_tokens": reasoning},
        "total_tokens": input_tokens + output_tokens,
    }


class SseWriter(ResponseWriter):
    def __init__(self, handler, parsed: ParsedRequest) -> None:
        super().__init__(handler, parsed)
        self.sequence = 0
        self.response = {
            "id": make_id("resp"),
            "object": "response",
            "created_at": int(time.time()),
            "model": parsed.model,
            "status": "in_progress",
            "error": None,
            "incomplete_details": None,
            "output": self.output,
            "usage": None,
            "parallel_tool_calls": self.body.get("parallel_tool_calls") is not False,
            "tool_choice": self.body.get("tool_choice") or "auto",
            "tools": self.body.get("tools", []),
            "reasoning": self.body.get("reasoning"),
            "max_output_tokens": self.limit,
        }

    def _event(self, kind: str, **fields: Any) -> None:
        name = f"response.{kind}"
        if "response" not in fields:
            fields["output_index"] = len(self.output)
        self.send_event(
            name, {"type": name, "sequence_number": self.sequence, **fields}
        )
        self.sequence += 1

    def start(self) -> None:
        if self.headers_sent:
            return
        self._start_stream()
        self._event("created", response=self.response)
        self._event("in_progress", response=self.response)

    def _done(self, item: dict) -> None:
        if "status" in item:
            item["status"] = "incomplete" if self.truncated else "completed"
        self._event("output_item.done", item=item)
        self.output.append(item)

    def send_reasoning(
        self,
        summary: str,
        *,
        content_type: str = "reasoning_text",
        omit_summary: bool = False,
    ) -> None:
        if (self.body.get("reasoning") or {}).get("effort") == "none":
            return
        rid = make_id("rs")
        self.reasoning_tokens += max(16, (len(summary) + 3) // 4)
        item = {"type": "reasoning", "id": rid, "summary": [], "status": "in_progress"}
        self._event("output_item.added", item=item)
        if not omit_summary:
            pos = {"item_id": rid, "summary_index": 0}
            part = {"type": "summary_text", "text": ""}
            self._event("reasoning_summary_part.added", part=part, **pos)
            self._event("reasoning_summary_text.delta", delta=summary, **pos)
            self._event("reasoning_summary_text.done", text=summary, **pos)
            part["text"] = summary
            self._event("reasoning_summary_part.done", part=part, **pos)
            item["summary"] = [part]
        elif not self.encrypted:
            del item["summary"]  # Legacy OSS replay fixture.
        if self.encrypted:
            item["encrypted_content"] = encrypt_openai_reasoning(summary)
        else:
            text = f"Plaintext CoT: {summary}"
            pos = {"item_id": rid, "content_index": 0}
            self._event("reasoning_text.delta", delta=text, **pos)
            self._event("reasoning_text.done", text=text, **pos)
            item["content"] = [{"type": content_type, "text": text}]
        self._done(item)

    def stream_assistant_chunks(
        self,
        chunks: list[str],
        *,
        delay_s: float = 0.0,
        finish_item: bool = True,
        on_chunk_sent: Any = None,
    ) -> str:
        msg_id = make_id("msg")
        item = {
            "type": "message",
            "role": "assistant",
            "id": msg_id,
            "status": "in_progress",
            "content": [],
        }
        self._event("output_item.added", item=item)
        part = {"type": "output_text", "text": "", "annotations": [], "logprobs": []}
        pos = {"item_id": msg_id, "content_index": 0}
        self._event("content_part.added", part=part, **pos)
        chunks = self._limit_chunks(chunks)
        for idx, chunk in enumerate(chunks, start=1):
            self._event("output_text.delta", delta=chunk, logprobs=[], **pos)
            if on_chunk_sent is not None:
                on_chunk_sent(idx, chunk)
            if self.stream and delay_s > 0 and idx < len(chunks):
                time.sleep(delay_s)
        if finish_item:
            part["text"] = "".join(chunks)
            self._event("output_text.done", text=part["text"], logprobs=[], **pos)
            self._event("content_part.done", part=part, **pos)
            item["content"] = [part]
            self._done(item)
        return msg_id

    def send_function_call(
        self, call_id: str, name: str, arguments: dict[str, Any]
    ) -> None:
        args = json.dumps(arguments, ensure_ascii=False, separators=(",", ":"))
        self._tool(call_id, name, "function_call", "arguments", args)

    def send_custom_tool_call(self, call_id: str, name: str, input_text: str) -> None:
        self._tool(call_id, name, "custom_tool_call", "input", input_text)

    def _tool(
        self,
        call_id: str,
        name: str,
        kind: str,
        key: str,
        value: str,
        *,
        namespace: str | None = None,
    ) -> None:
        if not self._can_call(name, value):
            return
        item_id = make_id("fc" if key == "arguments" else "ctc")
        item = {"id": item_id, "call_id": call_id, "type": kind, "name": name, key: ""}
        if namespace:
            item["namespace"] = namespace
        if key == "arguments":
            item["status"] = "in_progress"
        self._event("output_item.added", item=item)
        self._event(f"{kind}_{key}.delta", item_id=item_id, delta=value)
        self._event(f"{kind}_{key}.done", item_id=item_id, **{key: value})
        item[key] = value
        self._done(item)

    def send_mcp_probe(self, *, search: bool) -> None:
        entries = list(self.body.get("tools", []))
        for item in self.body.get("input", []):
            if isinstance(item, dict) and item.get("type") in (
                "additional_tools",
                "tool_search_output",
            ):
                entries.extend(item["tools"])
        if search and any(t.get("type") == "tool_search" for t in entries):
            item = {
                "type": "tool_search_call",
                "id": make_id("ts"),
                "call_id": make_id("call"),
                "execution": "client",
                "status": "in_progress",
                "arguments": {"query": "protocol_probe"},
            }
            self._event("output_item.added", item=item)
            self._done(item)
        elif any(
            t.get("name") == "mcp__fixture_b"
            and any(tool.get("name") == "protocol_probe" for tool in t.get("tools", []))
            for t in entries
        ):
            self._tool(
                make_id("call"),
                "protocol_probe",
                "function_call",
                "arguments",
                "{}",
                namespace="mcp__fixture_b",
            )
        else:
            self.send_assistant_text("Missing named MCP probe")

    def send_completed(self) -> None:
        status = "incomplete" if self.truncated else "completed"
        total = self.output_tokens
        self.response.update(
            status=status,
            usage=openai_usage(
                self.input_tokens, total, min(total, self.reasoning_tokens)
            ),
        )
        if self.truncated:
            self.response["incomplete_details"] = {"reason": "max_output_tokens"}
        else:
            self.response["completed_at"] = int(time.time())
        if self.stream:
            self._event(status, response=self.response)
        else:
            self._handler._send_json(HTTPStatus.OK, self.response)
