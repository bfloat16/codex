import json
import re
import time
from http import HTTPStatus
from typing import Any

from scripts.fake_server.claude import (
    ADAPTIVE_DEFAULT,
    ADAPTIVE_ONLY,
    WEB_SOURCE,
    web_search_blocks,
)
from scripts.fake_server.common import make_id
from scripts.fake_server.config import DEFAULT_MODEL
from scripts.fake_server.reasoning import (
    encrypt_anthropic_redacted_thinking,
    sign_anthropic_compaction,
    sign_anthropic_thinking,
)
from scripts.fake_server.requests import (
    ParsedRequest,
    ToolCallRecord,
    detect_tool_capabilities,
    extract_text_from_content,
    is_contextual_user_text,
)
from scripts.fake_server.writers import ResponseWriter


def parse_anthropic_request(
    req_num: int,
    headers: dict[str, str],
    body: dict[str, Any],
    *,
    reasoning_mode: str = "anthropic_encrypted",
    reasoning_encrypted: bool = True,
    estimated_input_tokens: int = 128,
) -> ParsedRequest:
    caps = detect_tool_capabilities(body)
    raw_messages = body.get("messages")
    messages = (
        [m for m in raw_messages if isinstance(m, dict)]
        if isinstance(raw_messages, list)
        else []
    )

    normalized_items: list[dict[str, Any]] = []
    user_turns: list[tuple[int, str]] = []
    subagent_tag: str | None = None
    all_call_ids: set[str] = set()
    all_output_ids: set[str] = set()
    item_counts: dict[str, int] = {}
    replayed_reasoning: list[dict[str, Any]] = []

    for msg in messages:
        role = str(msg.get("role", "user"))
        content = msg.get("content")
        blocks = (
            content
            if isinstance(content, list)
            else (
                [{"type": "text", "text": content}] if isinstance(content, str) else []
            )
        )
        for block in blocks:
            if not isinstance(block, dict):
                continue
            btype = str(block.get("type", "unknown"))
            count_key = f"{btype}:{role}"
            item_counts[count_key] = item_counts.get(count_key, 0) + 1

            if btype == "text":
                text = str(block.get("text", ""))
                idx = len(normalized_items)
                normalized_items.append({"type": "message", "role": role, "text": text})
                if block.get("citations"):
                    normalized_items[-1]["citations"] = block["citations"]
                if role == "user":
                    tag_match = re.search(r"\[FAKE_SUBAGENT:([a-zA-Z0-9_-]+)\]", text)
                    if tag_match:
                        subagent_tag = tag_match.group(1)
                    if not is_contextual_user_text(text):
                        user_turns.append((idx, text.strip()))
            elif btype == "compaction":
                normalized_items.append(block)
            elif btype == "server_tool_use" and block.get("name") == "web_search":
                all_call_ids.add(block["id"])
                normalized_items.append({**block, "call_id": block["id"]})
            elif btype == "web_search_tool_result":
                all_output_ids.add(block["tool_use_id"])
                normalized_items.append({**block, "call_id": block["tool_use_id"]})
            elif btype == "thinking":
                replayed_reasoning.append(block)
                normalized_items.append(
                    {
                        "type": "reasoning",
                        "text": str(block.get("thinking", "")),
                        "signature": block.get("signature"),
                    }
                )
            elif btype == "redacted_thinking":
                replayed_reasoning.append(block)
                normalized_items.append(
                    {
                        "type": "redacted_thinking",
                        "data": block.get("data"),
                    }
                )
            elif btype == "tool_use":
                call_id = str(block.get("id", ""))
                name = str(block.get("name", ""))
                inp = block.get("input")
                args_str = json.dumps(
                    inp if inp is not None else {}, ensure_ascii=False
                )
                if call_id:
                    all_call_ids.add(call_id)
                normalized_items.append(
                    {
                        "type": "function_call",
                        "call_id": call_id,
                        "name": name,
                        "arguments": args_str,
                    }
                )
            elif btype == "tool_result":
                call_id = str(block.get("tool_use_id", ""))
                out_text = extract_text_from_content(block.get("content"))
                if call_id:
                    all_output_ids.add(call_id)
                normalized_items.append(
                    {
                        "type": "function_call_output",
                        "call_id": call_id,
                        "output": out_text,
                    }
                )

    turn_start = user_turns[-1][0] + 1 if user_turns else 0
    current_turn_calls: list[ToolCallRecord] = []
    current_turn_outputs: dict[str, str] = {}
    current_turn_notifications: list[str] = []
    current_turn_aborts: list[str] = []

    for item in normalized_items[turn_start:]:
        itype = item.get("type")
        if itype == "function_call":
            current_turn_calls.append(
                ToolCallRecord(
                    kind="function_call",
                    name=str(item.get("name", "")),
                    call_id=str(item.get("call_id", "")),
                    payload=str(item.get("arguments", "")),
                )
            )
        elif itype == "function_call_output":
            call_id = str(item.get("call_id", ""))
            if call_id:
                current_turn_outputs[call_id] = str(item.get("output", ""))
        elif itype == "message" and item.get("role") == "user":
            text = str(item.get("text", ""))
            if "<task-notification>" in text:
                current_turn_notifications.append(text)
            if "<turn_aborted>" in text:
                current_turn_aborts.append(text)

    session_key = (
        headers.get("session_id")
        or headers.get("x-client-request-id")
        or ("subagent" if subagent_tag else "main-anthropic")
    )

    return ParsedRequest(
        req_num=req_num,
        session_key=session_key,
        model=str(body.get("model", DEFAULT_MODEL)),
        raw_body=body,
        input_items=normalized_items,
        tools=caps,
        user_turns=user_turns,
        subagent_tag=subagent_tag,
        current_turn_calls=current_turn_calls,
        current_turn_outputs=current_turn_outputs,
        current_turn_notifications=current_turn_notifications,
        current_turn_aborts=current_turn_aborts,
        all_call_ids=all_call_ids,
        all_output_ids=all_output_ids,
        item_counts=item_counts,
        api_style="anthropic_style",
        reasoning_mode=reasoning_mode,
        reasoning_encrypted=reasoning_encrypted,
        replayed_reasoning=replayed_reasoning,
        estimated_input_tokens=estimated_input_tokens,
    )


class AnthropicSseWriter(ResponseWriter):
    """Emits Anthropic Messages API SSE (`POST /v1/messages`) frames."""

    def __init__(self, handler, parsed: ParsedRequest) -> None:
        super().__init__(handler, parsed)
        self.message = {
            "id": make_id("msg"),
            "type": "message",
            "role": "assistant",
            "content": self.output,
            "model": parsed.model,
            "stop_reason": None,
            "stop_sequence": None,
        }
        thinking = self.body.get("thinking", {})
        modern = (
            parsed.model in ADAPTIVE_DEFAULT or parsed.model == "claude-mythos-preview"
        )
        self.thinking = thinking.get("type", "adaptive" if modern else "disabled") in (
            "enabled",
            "adaptive",
        )
        default_omit = parsed.model in ADAPTIVE_ONLY
        self.omit = (
            thinking.get("display") or ("omitted" if default_omit else "summarized")
        ) == "omitted"
        self.stop_sequence = None

    def _usage(self, total: int) -> dict:
        cache_read = self.input_tokens // 2
        cache_create = self.input_tokens // 8
        if "compaction" in self.body:
            return {
                "input_tokens": 0,
                "output_tokens": 0,
                "iterations": [
                    {
                        "type": "compaction",
                        "input_tokens": self.input_tokens,
                        "output_tokens": total,
                        "cache_read_input_tokens": 0,
                        "cache_creation_input_tokens": 0,
                    }
                ],
            }
        return {
            "input_tokens": self.input_tokens - cache_read - cache_create,
            "cache_read_input_tokens": cache_read,
            "cache_creation_input_tokens": cache_create,
            "output_tokens": total,
            "output_tokens_details": {
                "thinking_tokens": min(total, self.reasoning_tokens)
            },
        }

    def _event(self, kind: str, **fields: Any) -> None:
        if kind.startswith("content_block_"):
            fields["index"] = len(self.output)
        self.send_event(kind, {"type": kind, **fields})

    def start(self) -> None:
        if self.headers_sent:
            return
        self._start_stream()
        usage = self._usage(0)
        if not self.encrypted:
            # OSS gateways defer input/cache counts to message_delta.
            for key in (
                "input_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            ):
                usage[key] = 0
        self._event("message_start", message={**self.message, "usage": usage})

    def _stop_block(self, **block: Any) -> None:
        self._event("content_block_stop")
        self.output.append(block)

    def _send_block(self, block: dict) -> None:
        self._event("content_block_start", content_block=block)
        self._stop_block(**block)

    def send_compaction(self) -> None:
        self.start()
        summary = "[FakeServer Compacted Summary] Previous turns summarized."
        self._limit_chunks([summary])
        if not self.truncated:
            self._send_block(
                {
                    "type": "compaction",
                    "content": summary,
                    "signature": sign_anthropic_compaction(summary),
                }
            )
        self.send_completed(
            stop_reason="max_tokens" if self.truncated else "compaction"
        )

    def send_reasoning(self, summary: str) -> None:
        if not self.thinking:
            return
        self.reasoning_tokens += max(16, (len(summary) + 3) // 4)
        if self.omit:
            summary = ""
        block = {"type": "thinking", "thinking": ""}
        if self.encrypted:
            block["signature"] = ""
        self._event("content_block_start", content_block=block)
        if summary:
            self._event(
                "content_block_delta",
                delta={"type": "thinking_delta", "thinking": summary},
            )
            block["thinking"] = summary
        if self.encrypted:
            block["signature"] = sign_anthropic_thinking(summary)
            self._event(
                "content_block_delta",
                delta={"type": "signature_delta", "signature": block["signature"]},
            )
        self._stop_block(**block)

    def send_redacted_reasoning(self, note: str) -> None:
        if not self.encrypted or not self.thinking:
            return
        self.reasoning_tokens += max(16, (len(note) + 3) // 4)
        block = {
            "type": "redacted_thinking",
            "data": encrypt_anthropic_redacted_thinking(note),
        }
        self._send_block(block)

    def stream_assistant_chunks(
        self,
        chunks: list[str],
        *,
        delay_s: float = 0.0,
        finish_item: bool = True,
        on_chunk_sent: Any = None,
        citations: list[dict] | None = None,
    ) -> str:
        idx = len(self.output)
        if sequences := self.body.get("stop_sequences"):
            text = "".join(chunks)
            matches = [(text.index(seq), seq) for seq in sequences if seq in text]
            if matches:
                end, self.stop_sequence = min(matches)
                chunks = [text[:end]]
        chunks = self._limit_chunks(chunks)
        if self.truncated:
            self.stop_sequence = None
        self._event("content_block_start", content_block={"type": "text", "text": ""})
        for chunk_idx, chunk in enumerate(chunks, start=1):
            self._event(
                "content_block_delta", delta={"type": "text_delta", "text": chunk}
            )
            if on_chunk_sent is not None:
                on_chunk_sent(chunk_idx, chunk)
            if self.stream and delay_s > 0 and chunk_idx < len(chunks):
                time.sleep(delay_s)
        if finish_item:
            block = {"type": "text", "text": "".join(chunks)}
            if citations and block["text"]:
                for citation in citations:
                    self._event(
                        "content_block_delta",
                        delta={"type": "citations_delta", "citation": citation},
                    )
                block["citations"] = citations
            self._stop_block(**block)
        return f"{self.message['id']}-text-{idx}"

    def send_function_call(
        self, call_id: str, name: str, arguments: dict[str, Any]
    ) -> None:
        args_json = json.dumps(arguments, ensure_ascii=False, separators=(",", ":"))
        if not self._can_call(name, args_json):
            return
        self._send_tool_block(
            {"type": "tool_use", "id": call_id, "name": name, "input": arguments},
            args_json,
        )

    def _send_tool_block(self, block: dict, args_json: str) -> None:
        self._event("content_block_start", content_block={**block, "input": {}})
        self._event(
            "content_block_delta",
            delta={"type": "input_json_delta", "partial_json": args_json},
        )
        self._stop_block(**block)

    def send_web_search(self) -> None:
        self.start()
        if self.body["messages"][-1]["role"] == "assistant":
            self.stream_assistant_chunks(
                ["web-search-ok"],
                # Distinct cited passages can point to the same URL.
                citations=[
                    {
                        "type": "web_search_result_location",
                        **WEB_SOURCE,
                        "encrypted_index": index,
                        "cited_text": passage,
                    }
                    for index, passage in (
                        ("fake-search-index", "Example Domain"),
                        ("fake-search-index-2", "More information"),
                    )
                ],
            )
            self.send_completed()
            return
        call, result = web_search_blocks(make_id("srvtoolu"))
        args_json = json.dumps(call["input"], separators=(",", ":"))
        self._limit_chunks([args_json])
        if not self.truncated:
            self._send_tool_block(call, args_json)
            self._send_block(result)
        self.send_completed(
            stop_reason="max_tokens" if self.truncated else "pause_turn"
        )

    def send_custom_tool_call(self, call_id: str, name: str, input_text: str) -> None:
        self.send_function_call(call_id, name, {"input": input_text})

    def send_mcp_probe(self, *, search: bool) -> None:
        if search and "tool_search" in self.tools:
            self.send_function_call(
                make_id("toolu"), "tool_search", {"query": "protocol_probe"}
            )
        else:
            self.send_function_call(
                make_id("toolu"), "mcp__fixture_b__protocol_probe", {}
            )

    def send_completed(self, *, stop_reason: str | None = None) -> None:
        if stop_reason is not None:
            reason = stop_reason
        elif self.truncated or self.limit == 0:
            reason = "max_tokens"
        elif self.stop_sequence:
            reason = "stop_sequence"
        elif any(block["type"] == "tool_use" for block in self.output):
            reason = "tool_use"
        else:
            reason = "end_turn"
        usage = self._usage(self.output_tokens)
        delta = {"stop_reason": reason, "stop_sequence": self.stop_sequence}
        if reason == "refusal":
            delta["stop_details"] = {
                "type": "refusal",
                "explanation": "Simulated refusal.",
            }
        if self.stream and self.encrypted:
            usage = {
                k: v
                for k, v in usage.items()
                if k.startswith("output_") or k == "iterations"
            }
        if reason == "pause_turn":
            usage["server_tool_use"] = {
                "web_search_requests": 1,
                "web_fetch_requests": 0,
            }
        if self.stream:
            self._event("message_delta", delta=delta, usage=usage)
            self._event("message_stop")
        else:
            self._handler._send_json(
                HTTPStatus.OK, {**self.message, **delta, "usage": usage}
            )
