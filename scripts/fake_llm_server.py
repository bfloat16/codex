#!/usr/bin/env python3
"""Deterministic Fake OpenAI Responses API LLM Server for testing Codex CLI.

Supports:
- Fixed multi-turn test workflow covering basic file edits (apply_patch),
  long-running command timeout -> auto-backgrounding -> <task-notification>,
  background command killing (task_stop), foreground + background subagent
  scheduling (agent + task_stop), slow streaming for mid-stream Esc interrupt,
  and server-simulated mid-stream disconnects / response.incomplete.
- Explicit scenario triggers by keyword in any prompt (e.g. `help`, `edit`,
  `bg-timeout`, `bg-kill`, `subagent`, `subagent-kill`, `slow`, `stream-drop`,
  `stream-drop-once`, `stream-incomplete`, `plan`, `echo ...`).
- Automatic multi-turn & Rewind integrity auditing on every request:
  detects rewinds, checks for leaked future/interrupted markers, checks for
  orphaned tool calls/outputs, and verifies kept-prefix consistency.
- Pure Python 3.10+ standard library (zero external dependencies).
"""

import argparse
import base64
from dataclasses import dataclass
from dataclasses import field
import datetime as dt
import hashlib
import hmac
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import re
import sys
import threading
import time
from typing import Any
import uuid

DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 8787
DEFAULT_MODEL = "gpt-6.3-astra"
DEFAULT_OSS_MODEL = "oss-reasoning-demo"
DEMO_ARTIFACT_FILE = "fake_rewind_demo.txt"
FAKE_CRYPTO_SECRET = b"codex-fake-llm-server-hmac-key-v1"
OPENAI_ENCRYPTED_PREFIX = "gAAAAA"
ANTHROPIC_SIGNATURE_PREFIX = "EqoBCgIY"
ANTHROPIC_REDACTED_PREFIX = "EmwKAhgB"
OSS_MODEL_HINTS = (
    "oss",
    "open",
    "deepseek",
    "qwen",
    "kimi",
    "glm",
    "minimax",
    "llama",
    "mistral",
)

FIXED_FLOW_SCENARIOS = [
    "edit",
    "bg-timeout",
    "bg-kill",
    "subagent",
    "slow",
    "edit2",
]

CONTEXTUAL_USER_PREFIXES = (
    "<environment_context>",
    "<permissions instructions>",
    "<user_instructions>",
    "<collaboration_mode>",
    "<skills_instructions>",
    "<task-notification>",
    "<turn_aborted>",
    "<INSTRUCTIONS>",
    "# AGENTS.md",
    "<apps_instructions>",
    "<realtime_conversation>",
    "<subagent_notification>",
    "<memory_context>",
    "<system_reminder>",
)

SESSION_ID_PATTERNS = (
    re.compile(r"Process running with session ID\s+(\d+)", re.IGNORECASE),
    re.compile(r'"session_id"\s*:\s*(\d+)'),
    re.compile(r"session_id\s*[:=]\s*(\d+)", re.IGNORECASE),
)

AGENT_ID_PATTERNS = (
    re.compile(r"agentId:\s*([0-9a-fA-F-]{8,})"),
    re.compile(r'"agent_id"\s*:\s*"([^"]+)"'),
)


def utc_now() -> str:
    return dt.datetime.now(tz=dt.timezone.utc).strftime("%H:%M:%S.%f")[:-3]


def short_hash(value: Any) -> str:
    encoded = json.dumps(
        value, ensure_ascii=False, sort_keys=True, separators=(",", ":")
    ).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()[:10]


def make_id(prefix: str) -> str:
    return f"{prefix}_{uuid.uuid4().hex[:10]}"


def _sign_blob(prefix: str, payload: dict[str, Any]) -> str:
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    mac = hmac.new(FAKE_CRYPTO_SECRET, raw, hashlib.sha256).digest()
    encoded = base64.b64encode(mac + raw).decode("ascii")
    return f"{prefix}{encoded}"


def _verify_blob(prefix: str, token: str) -> tuple[bool, dict[str, Any] | str]:
    if not isinstance(token, str) or not token.startswith(prefix):
        return False, f"missing prefix `{prefix}`"
    try:
        decoded = base64.b64decode(token[len(prefix) :], validate=True)
    except Exception as err:
        return False, f"invalid base64: {err}"
    if len(decoded) <= 32:
        return False, "payload too short"
    mac, raw = decoded[:32], decoded[32:]
    expected = hmac.new(FAKE_CRYPTO_SECRET, raw, hashlib.sha256).digest()
    if not hmac.compare_digest(mac, expected):
        return False, "HMAC mismatch"
    try:
        payload = json.loads(raw.decode("utf-8"))
    except Exception as err:
        return False, f"invalid JSON payload: {err}"
    if not isinstance(payload, dict):
        return False, "payload is not an object"
    return True, payload


def encrypt_openai_reasoning(plaintext: str) -> str:
    return _sign_blob(
        OPENAI_ENCRYPTED_PREFIX,
        {
            "v": 1,
            "kind": "openai_reasoning",
            "text": plaintext,
            "nonce": uuid.uuid4().hex[:8],
        },
    )


def verify_openai_reasoning(blob: str) -> tuple[bool, str]:
    ok, payload = _verify_blob(OPENAI_ENCRYPTED_PREFIX, blob)
    if not ok or not isinstance(payload, dict):
        return False, str(payload)
    if payload.get("kind") != "openai_reasoning":
        return False, f"unexpected kind `{payload.get('kind')}`"
    return True, str(payload.get("text", ""))


def sign_anthropic_thinking(thinking: str) -> str:
    mac = hmac.new(
        FAKE_CRYPTO_SECRET, thinking.encode("utf-8"), hashlib.sha256
    ).digest()
    return f"{ANTHROPIC_SIGNATURE_PREFIX}{base64.b64encode(mac).decode('ascii')}"


def verify_anthropic_thinking_signature(thinking: str, signature: str) -> bool:
    if not isinstance(signature, str) or not signature:
        return False
    expected = sign_anthropic_thinking(thinking)
    return hmac.compare_digest(expected, signature)


def encrypt_anthropic_redacted_thinking(plaintext: str) -> str:
    return _sign_blob(
        ANTHROPIC_REDACTED_PREFIX,
        {
            "v": 1,
            "kind": "anthropic_redacted_thinking",
            "text": plaintext,
            "nonce": uuid.uuid4().hex[:8],
        },
    )


def verify_anthropic_redacted_thinking(data: str) -> tuple[bool, str]:
    ok, payload = _verify_blob(ANTHROPIC_REDACTED_PREFIX, data)
    if not ok or not isinstance(payload, dict):
        return False, str(payload)
    if payload.get("kind") != "anthropic_redacted_thinking":
        return False, f"unexpected kind `{payload.get('kind')}`"
    return True, str(payload.get("text", ""))


def resolve_reasoning_mode(
    path: str,
    api_style: str,
    body: dict[str, Any],
    configured_mode: str,
) -> tuple[str, bool]:
    """Resolve `(mode_label, encrypted)` for the current request."""
    if "/encrypted/" in path:
        encrypted = True
    elif "/unencrypted/" in path:
        encrypted = False
    elif configured_mode == "encrypted":
        encrypted = True
    elif configured_mode == "unencrypted":
        encrypted = False
    elif api_style == "openai_style":
        include = body.get("include")
        encrypted = (
            isinstance(include, list) and "reasoning.encrypted_content" in include
        )
    else:
        model = str(body.get("model", "")).lower()
        encrypted = not any(hint in model for hint in OSS_MODEL_HINTS)

    prefix = "anthropic" if api_style == "anthropic_style" else "openai"
    suffix = "encrypted" if encrypted else "unencrypted"
    return f"{prefix}_{suffix}", encrypted


def estimate_request_input_tokens(raw_body: bytes) -> int:
    return max(128, (len(raw_body) + 3) // 4)


def extract_text_from_content(content: Any) -> str:
    if isinstance(content, str):
        return content
    if not isinstance(content, list):
        return ""
    parts: list[str] = []
    for part in content:
        if isinstance(part, str):
            parts.append(part)
        elif isinstance(part, dict):
            text = part.get("text")
            if isinstance(text, str):
                parts.append(text)
    return "\n".join(parts)


def is_contextual_user_text(text: str) -> bool:
    stripped = text.lstrip()
    if not stripped:
        return True
    return any(stripped.startswith(prefix) for prefix in CONTEXTUAL_USER_PREFIXES)


def extract_session_id(output_text: str) -> str | None:
    for pattern in SESSION_ID_PATTERNS:
        match = pattern.search(output_text)
        if match:
            return match.group(1)
    return None


def extract_agent_id(output_text: str) -> str | None:
    for pattern in AGENT_ID_PATTERNS:
        match = pattern.search(output_text)
        if match:
            return match.group(1)
    return None


@dataclass
class ToolCapabilities:
    shell_tool: str = "exec_command"
    shell_arg_key: str = "cmd"
    apply_patch_kind: str | None = "custom"
    has_agent: bool = False
    has_send_message: bool = False
    has_task_stop: bool = False
    has_update_plan: bool = False
    tool_names: list[str] = field(default_factory=list)


def _collect_tool_entries(entries: Any, out: list[dict[str, Any]]) -> None:
    if not isinstance(entries, list):
        return
    for entry in entries:
        if not isinstance(entry, dict):
            continue
        if entry.get("type") == "namespace" and isinstance(entry.get("tools"), list):
            _collect_tool_entries(entry["tools"], out)
        else:
            out.append(entry)


def detect_tool_capabilities(body: dict[str, Any]) -> ToolCapabilities:
    caps = ToolCapabilities()
    flattened: list[dict[str, Any]] = []
    _collect_tool_entries(body.get("tools"), flattened)
    raw_input = body.get("input")
    if isinstance(raw_input, list):
        for item in raw_input:
            if isinstance(item, dict) and item.get("type") == "additional_tools":
                _collect_tool_entries(item.get("tools"), flattened)

    if not flattened:
        return caps

    names: list[str] = []
    apply_patch_kind: str | None = None
    shell_candidates: list[str] = []

    for tool in flattened:
        name = tool.get("name")
        tool_type = tool.get("type")
        if isinstance(name, str):
            names.append(name)
            if name == "apply_patch":
                apply_patch_kind = "custom" if tool_type == "custom" else "function"
            elif name in ("exec_command", "shell_command", "shell"):
                shell_candidates.append(name)
            elif name == "agent":
                caps.has_agent = True
            elif name == "send_message":
                caps.has_send_message = True
            elif name == "task_stop":
                caps.has_task_stop = True
            elif name == "update_plan":
                caps.has_update_plan = True

    caps.tool_names = names
    caps.apply_patch_kind = apply_patch_kind
    if "exec_command" in shell_candidates:
        caps.shell_tool = "exec_command"
        caps.shell_arg_key = "cmd"
    elif "shell_command" in shell_candidates:
        caps.shell_tool = "shell_command"
        caps.shell_arg_key = "command"
    elif "shell" in shell_candidates:
        caps.shell_tool = "shell"
        caps.shell_arg_key = "command"
    return caps


@dataclass
class ToolCallRecord:
    kind: str
    name: str
    call_id: str
    payload: str


@dataclass
class ParsedRequest:
    req_num: int
    session_key: str
    model: str
    raw_body: dict[str, Any]
    input_items: list[dict[str, Any]]
    tools: ToolCapabilities
    user_turns: list[tuple[int, str]]
    subagent_tag: str | None
    current_turn_calls: list[ToolCallRecord]
    current_turn_outputs: dict[str, str]
    current_turn_notifications: list[str]
    current_turn_aborts: list[str]
    all_call_ids: set[str]
    all_output_ids: set[str]
    item_counts: dict[str, int]
    api_style: str = "openai_style"
    reasoning_mode: str = "openai_encrypted"
    reasoning_encrypted: bool = True
    include: list[str] = field(default_factory=list)
    replayed_reasoning: list[dict[str, Any]] = field(default_factory=list)
    estimated_input_tokens: int = 128

    @property
    def turn_index(self) -> int:
        return len(self.user_turns)

    @property
    def latest_prompt(self) -> str:
        return self.user_turns[-1][1] if self.user_turns else ""


def parse_anthropic_request(
    req_num: int,
    headers: dict[str, str],
    body: dict[str, Any],
    *,
    reasoning_mode: str = "anthropic_encrypted",
    reasoning_encrypted: bool = True,
    estimated_input_tokens: int = 128,
) -> ParsedRequest:
    caps = ToolCapabilities()
    raw_tools = body.get("tools")
    if isinstance(raw_tools, list):
        names: list[str] = []
        apply_patch_kind: str | None = None
        shell_candidates: list[str] = []
        for tool in raw_tools:
            if not isinstance(tool, dict):
                continue
            name = tool.get("name")
            if not isinstance(name, str):
                continue
            names.append(name)
            if name == "apply_patch":
                apply_patch_kind = "custom"
            elif name in ("exec_command", "shell_command", "shell"):
                shell_candidates.append(name)
            elif name == "agent":
                caps.has_agent = True
            elif name == "send_message":
                caps.has_send_message = True
            elif name == "task_stop":
                caps.has_task_stop = True
            elif name == "update_plan":
                caps.has_update_plan = True
        caps.tool_names = names
        caps.apply_patch_kind = apply_patch_kind
        if "exec_command" in shell_candidates:
            caps.shell_tool = "exec_command"
            caps.shell_arg_key = "cmd"
        elif "shell_command" in shell_candidates:
            caps.shell_tool = "shell_command"
            caps.shell_arg_key = "command"
        elif "shell" in shell_candidates:
            caps.shell_tool = "shell"
            caps.shell_arg_key = "command"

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
                if role == "user":
                    tag_match = re.search(r"\[FAKE_SUBAGENT:([a-zA-Z0-9_-]+)\]", text)
                    if tag_match:
                        subagent_tag = tag_match.group(1)
                    if not is_contextual_user_text(text):
                        user_turns.append((idx, text.strip()))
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
    items = (
        [item for item in raw_input if isinstance(item, dict)]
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
        elif item_type in ("function_call", "custom_tool_call"):
            call_id = item.get("call_id")
            if isinstance(call_id, str) and call_id:
                all_call_ids.add(call_id)
        elif item_type in ("function_call_output", "custom_tool_call_output"):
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
        if item_type == "function_call":
            current_turn_calls.append(
                ToolCallRecord(
                    kind="function_call",
                    name=str(item.get("name", "")),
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
        elif item_type in ("function_call_output", "custom_tool_call_output"):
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


@dataclass
class AuditReport:
    req_num: int
    session_key: str
    turn_index: int
    user_prompts: list[str]
    history_digest: str
    orphan_tool_calls: list[str]
    orphan_tool_outputs: list[str]
    rewind_detected: bool
    rewind_from_turns: int | None
    rewind_to_turns: int | None
    prefix_ok: bool
    leaked_future_markers: list[str]
    leaked_interrupted_markers: list[str]
    reasoning_mode: str
    reasoning_items_received: int
    reasoning_verified_count: int
    reasoning_redacted_count: int
    reasoning_errors: list[str]
    passed: bool

    def format_inline_block(self) -> str:
        status = "PASS" if self.passed else "FAIL"
        lines = [
            "---",
            f"[FakeServer Audit: {status}] req=#{self.req_num} | mode={self.reasoning_mode} | user_turns={self.turn_index} | digest={self.history_digest}",
            f"  prompts={self.user_prompts}",
            f"  orphan_tool_calls={len(self.orphan_tool_calls)} | orphan_tool_outputs={len(self.orphan_tool_outputs)}",
            f"  reasoning_replayed={self.reasoning_items_received} | verified={self.reasoning_verified_count} | redacted={self.reasoning_redacted_count} | errors={len(self.reasoning_errors)}",
        ]
        if self.rewind_detected:
            lines.append(
                f"  REWIND DETECTED: turns {self.rewind_from_turns} -> {self.rewind_to_turns} "
                f"| prefix_ok={self.prefix_ok} "
                f"| leaked_future={len(self.leaked_future_markers)} "
                f"| leaked_interrupted={len(self.leaked_interrupted_markers)}"
            )
        elif self.leaked_interrupted_markers:
            lines.append(
                f"  WARNING: leaked_interrupted_markers={self.leaked_interrupted_markers}"
            )
        if not self.passed:
            if self.orphan_tool_calls:
                lines.append(f"  ! orphan_tool_calls={self.orphan_tool_calls}")
            if self.orphan_tool_outputs:
                lines.append(f"  ! orphan_tool_outputs={self.orphan_tool_outputs}")
            if self.leaked_future_markers:
                lines.append(f"  ! leaked_future_markers={self.leaked_future_markers}")
            if self.leaked_interrupted_markers:
                lines.append(
                    f"  ! leaked_interrupted_markers={self.leaked_interrupted_markers}"
                )
            if self.reasoning_errors:
                lines.append(f"  ! reasoning_errors={self.reasoning_errors}")
        return "\n".join(lines)

    def to_dict(self) -> dict[str, Any]:
        return {
            "req_num": self.req_num,
            "session_key": self.session_key,
            "turn_index": self.turn_index,
            "user_prompts": self.user_prompts,
            "history_digest": self.history_digest,
            "orphan_tool_calls": self.orphan_tool_calls,
            "orphan_tool_outputs": self.orphan_tool_outputs,
            "rewind_detected": self.rewind_detected,
            "rewind_from_turns": self.rewind_from_turns,
            "rewind_to_turns": self.rewind_to_turns,
            "prefix_ok": self.prefix_ok,
            "leaked_future_markers": self.leaked_future_markers,
            "leaked_interrupted_markers": self.leaked_interrupted_markers,
            "reasoning_mode": self.reasoning_mode,
            "reasoning_items_received": self.reasoning_items_received,
            "reasoning_verified_count": self.reasoning_verified_count,
            "reasoning_redacted_count": self.reasoning_redacted_count,
            "reasoning_errors": self.reasoning_errors,
            "passed": self.passed,
        }


def audit_replayed_reasoning(parsed: ParsedRequest) -> tuple[int, int, list[str]]:
    """Verify every replayed reasoning/thinking item matches the active mode's contract."""
    verified = 0
    redacted = 0
    errors: list[str] = []

    for idx, item in enumerate(parsed.replayed_reasoning):
        if parsed.reasoning_mode == "openai_encrypted":
            enc = item.get("encrypted_content")
            if not isinstance(enc, str) or not enc:
                errors.append(f"openai_encrypted item[{idx}] missing encrypted_content")
                continue
            ok, detail = verify_openai_reasoning(enc)
            if ok:
                verified += 1
            else:
                errors.append(f"openai_encrypted item[{idx}] invalid blob: {detail}")
        elif parsed.reasoning_mode == "openai_unencrypted":
            enc = item.get("encrypted_content")
            if isinstance(enc, str) and enc:
                errors.append(
                    f"openai_unencrypted item[{idx}] unexpectedly had encrypted_content"
                )
                continue
            content_text = extract_text_from_content(item.get("content"))
            summary_text = extract_text_from_content(item.get("summary"))
            if content_text.strip() or summary_text.strip():
                verified += 1
            else:
                errors.append(
                    f"openai_unencrypted item[{idx}] had empty content and summary"
                )
        elif parsed.reasoning_mode == "anthropic_encrypted":
            btype = item.get("type")
            if btype == "thinking":
                thinking = item.get("thinking")
                sig = item.get("signature")
                if not isinstance(thinking, str) or not isinstance(sig, str) or not sig:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] thinking missing signature"
                    )
                    continue
                if verify_anthropic_thinking_signature(thinking, sig):
                    verified += 1
                else:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] invalid thinking signature"
                    )
            elif btype == "redacted_thinking":
                data = item.get("data")
                if not isinstance(data, str) or not data:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] redacted_thinking missing data"
                    )
                    continue
                ok, detail = verify_anthropic_redacted_thinking(data)
                if ok:
                    verified += 1
                    redacted += 1
                else:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] invalid redacted_thinking: {detail}"
                    )
        elif parsed.reasoning_mode == "anthropic_unencrypted":
            btype = item.get("type")
            if btype != "thinking":
                errors.append(
                    f"anthropic_unencrypted item[{idx}] unexpected block type `{btype}`"
                )
                continue
            sig = item.get("signature")
            if isinstance(sig, str) and sig:
                errors.append(
                    f"anthropic_unencrypted item[{idx}] unexpectedly had signature"
                )
                continue
            thinking = str(item.get("thinking", ""))
            if thinking.strip():
                verified += 1
            else:
                errors.append(
                    f"anthropic_unencrypted item[{idx}] had empty thinking text"
                )

    return verified, redacted, errors


@dataclass
class SessionAuditState:
    last_prompts: list[str] = field(default_factory=list)
    last_input_len: int = 0
    max_turns_seen: int = 0
    turn_markers: dict[int, set[str]] = field(default_factory=dict)
    interrupted_markers: dict[int, set[str]] = field(default_factory=dict)
    drop_once_seen: set[str] = field(default_factory=set)


class ConversationAuditor:
    def __init__(self, log_file: Path | None = None) -> None:
        self._lock = threading.Lock()
        self._req_counter = 0
        self._sessions: dict[str, SessionAuditState] = {}
        self._records: list[dict[str, Any]] = []
        self._log_file = log_file

    def next_req_num(self) -> int:
        with self._lock:
            self._req_counter += 1
            return self._req_counter

    def reset(self) -> None:
        with self._lock:
            self._sessions.clear()
            self._records.clear()

    def snapshot_records(self) -> list[dict[str, Any]]:
        with self._lock:
            return list(self._records)

    def should_drop_once(self, session_key: str, key: str) -> bool:
        with self._lock:
            state = self._sessions.setdefault(session_key, SessionAuditState())
            if key in state.drop_once_seen:
                return False
            state.drop_once_seen.add(key)
            return True

    def record_emitted_marker(
        self,
        session_key: str,
        turn_index: int,
        marker: str,
        *,
        interrupted: bool = False,
    ) -> None:
        with self._lock:
            state = self._sessions.setdefault(session_key, SessionAuditState())
            if interrupted:
                state.interrupted_markers.setdefault(turn_index, set()).add(marker)
            else:
                state.turn_markers.setdefault(turn_index, set()).add(marker)

    def audit_request(self, parsed: ParsedRequest) -> AuditReport:
        raw_input_blob = json.dumps(parsed.input_items, ensure_ascii=False)
        prompts = [prompt for _, prompt in parsed.user_turns]
        digest = short_hash(
            [
                (
                    item.get("type"),
                    item.get("role"),
                    item.get("call_id"),
                    item.get("name"),
                )
                for item in parsed.input_items
            ]
        )

        orphan_calls = sorted(parsed.all_call_ids - parsed.all_output_ids)
        orphan_outputs = sorted(parsed.all_output_ids - parsed.all_call_ids)

        with self._lock:
            state = self._sessions.setdefault(parsed.session_key, SessionAuditState())
            prev_prompts = list(state.last_prompts)
            prev_len = len(prev_prompts)
            cur_len = len(prompts)

            rewind_detected = False
            rewind_from: int | None = None
            rewind_to: int | None = None
            prefix_ok = True
            leaked_future: list[str] = []
            leaked_interrupted: list[str] = []

            if prev_len > 0 and parsed.subagent_tag is None:
                # Rewind happened if total user turns shrank, if an existing prompt was
                # replaced, or if the same last prompt was replayed with a shorter history.
                if cur_len < prev_len:
                    rewind_detected = True
                elif cur_len == prev_len and (
                    prompts != prev_prompts
                    or len(parsed.input_items) < state.last_input_len
                ):
                    rewind_detected = True
                elif cur_len > prev_len and prompts[:prev_len] != prev_prompts:
                    rewind_detected = True

                if rewind_detected:
                    rewind_from = prev_len
                    rewind_to = cur_len
                    # Kept prefix is everything strictly before the replaced/new last turn.
                    kept_len = max(0, min(prev_len, cur_len) - 1)
                    if prompts[:kept_len] != prev_prompts[:kept_len]:
                        prefix_ok = False

                    # No marker from turns >= cur_len should remain in input!
                    for future_turn, markers in state.turn_markers.items():
                        if future_turn >= cur_len:
                            for marker in sorted(markers):
                                if marker in raw_input_blob:
                                    leaked_future.append(marker)

                    for interrupted_turn, markers in state.interrupted_markers.items():
                        if interrupted_turn >= cur_len:
                            for marker in sorted(markers):
                                if marker in raw_input_blob:
                                    leaked_interrupted.append(marker)

                    # Prune discarded future markers now that rewind occurred.
                    for t in [k for k in state.turn_markers if k >= cur_len]:
                        del state.turn_markers[t]
                    for t in [k for k in state.interrupted_markers if k >= cur_len]:
                        del state.interrupted_markers[t]

            if parsed.subagent_tag is None:
                state.last_prompts = prompts
                state.last_input_len = len(parsed.input_items)
                state.max_turns_seen = max(state.max_turns_seen, cur_len)

            (
                reasoning_verified_count,
                reasoning_redacted_count,
                reasoning_errors,
            ) = audit_replayed_reasoning(parsed)

            passed = (
                not orphan_calls
                and not orphan_outputs
                and prefix_ok
                and not leaked_future
                and not leaked_interrupted
                and not reasoning_errors
            )

            report = AuditReport(
                req_num=parsed.req_num,
                session_key=parsed.session_key,
                turn_index=cur_len,
                user_prompts=prompts,
                history_digest=digest,
                orphan_tool_calls=orphan_calls,
                orphan_tool_outputs=orphan_outputs,
                rewind_detected=rewind_detected,
                rewind_from_turns=rewind_from,
                rewind_to_turns=rewind_to,
                prefix_ok=prefix_ok,
                leaked_future_markers=leaked_future,
                leaked_interrupted_markers=leaked_interrupted,
                reasoning_mode=parsed.reasoning_mode,
                reasoning_items_received=len(parsed.replayed_reasoning),
                reasoning_verified_count=reasoning_verified_count,
                reasoning_redacted_count=reasoning_redacted_count,
                reasoning_errors=reasoning_errors,
                passed=passed,
            )

            record = {
                "ts": utc_now(),
                "api_style": parsed.api_style,
                "reasoning_mode": parsed.reasoning_mode,
                "include": parsed.include,
                "subagent": parsed.subagent_tag,
                "model": parsed.model,
                "item_counts": parsed.item_counts,
                "notifications_in_turn": len(parsed.current_turn_notifications),
                "aborts_in_turn": len(parsed.current_turn_aborts),
                "audit": report.to_dict(),
            }
            self._records.append(record)
            if self._log_file is not None:
                with self._log_file.open("a", encoding="utf-8", newline="\n") as fh:
                    fh.write(json.dumps(record, ensure_ascii=False) + "\n")

            return report


class ClientDisconnectedError(Exception):
    """Raised when the client closes the HTTP stream mid-response (e.g. Esc interrupt)."""


class SseWriter:
    def __init__(
        self,
        handler: BaseHTTPRequestHandler,
        response_id: str,
        *,
        encrypted: bool = True,
        input_tokens: int = 128,
    ) -> None:
        self._handler = handler
        self.response_id = response_id
        self.encrypted = encrypted
        self.input_tokens = input_tokens
        self.reasoning_tokens = 0
        self.headers_sent = False

    def start(self) -> None:
        if self.headers_sent:
            return
        self._handler.send_response(HTTPStatus.OK)
        self._handler.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self._handler.send_header("Cache-Control", "no-cache")
        self._handler.send_header("Connection", "close")
        self._handler.end_headers()
        self.headers_sent = True
        self.send_event(
            {
                "type": "response.created",
                "response": {"id": self.response_id},
            }
        )

    def send_event(self, payload: dict[str, Any]) -> None:
        frame = f"data: {json.dumps(payload, ensure_ascii=False, separators=(',', ':'))}\n\n"
        try:
            self._handler.wfile.write(frame.encode("utf-8"))
            self._handler.wfile.flush()
        except (
            BrokenPipeError,
            ConnectionResetError,
            ConnectionAbortedError,
            OSError,
        ) as err:
            raise ClientDisconnectedError(str(err)) from err

    def send_reasoning(
        self,
        summary: str,
        *,
        content_type: str = "reasoning_text",
        omit_summary: bool = False,
    ) -> None:
        reasoning_id = make_id("rs")
        self.reasoning_tokens += max(16, (len(summary) + 3) // 4)
        self.send_event(
            {
                "type": "response.output_item.added",
                "item": {
                    "type": "reasoning",
                    "id": reasoning_id,
                    "summary": [],
                },
            }
        )
        if not omit_summary:
            self.send_event(
                {
                    "type": "response.reasoning_summary_part.added",
                    "summary_index": 0,
                }
            )
            self.send_event(
                {
                    "type": "response.reasoning_summary_text.delta",
                    "summary_index": 0,
                    "delta": summary,
                }
            )
        if self.encrypted:
            done_item: dict[str, Any] = {
                "type": "reasoning",
                "id": reasoning_id,
                "summary": [{"type": "summary_text", "text": summary}],
                "encrypted_content": encrypt_openai_reasoning(summary),
            }
        else:
            cot_text = f"Plaintext CoT: {summary}"
            self.send_event(
                {
                    "type": "response.reasoning_text.delta",
                    "content_index": 0,
                    "delta": cot_text,
                }
            )
            done_item = {
                "type": "reasoning",
                "id": reasoning_id,
                "content": [{"type": content_type, "text": cot_text}],
                "encrypted_content": None,
            }
            if not omit_summary:
                done_item["summary"] = [{"type": "summary_text", "text": summary}]
        self.send_event(
            {
                "type": "response.output_item.done",
                "item": done_item,
            }
        )

    def send_redacted_reasoning(self, _note: str) -> None:
        return

    def stream_assistant_chunks(
        self,
        chunks: list[str],
        *,
        delay_s: float = 0.0,
        finish_item: bool = True,
        on_chunk_sent: Any = None,
    ) -> str:
        msg_id = make_id("msg")
        self.send_event(
            {
                "type": "response.output_item.added",
                "item": {
                    "type": "message",
                    "role": "assistant",
                    "id": msg_id,
                    "content": [],
                },
            }
        )
        sent: list[str] = []
        for idx, chunk in enumerate(chunks, start=1):
            self.send_event(
                {
                    "type": "response.output_text.delta",
                    "delta": chunk,
                }
            )
            sent.append(chunk)
            if on_chunk_sent is not None:
                on_chunk_sent(idx, chunk)
            if delay_s > 0 and idx < len(chunks):
                time.sleep(delay_s)

        full_text = "".join(sent)
        if finish_item:
            self.send_event(
                {
                    "type": "response.output_item.done",
                    "item": {
                        "type": "message",
                        "role": "assistant",
                        "id": msg_id,
                        "content": [{"type": "output_text", "text": full_text}],
                    },
                }
            )
        return msg_id

    def send_assistant_text(
        self, text: str, *, chunk_size: int = 80, delay_s: float = 0.01
    ) -> str:
        chunks = [
            text[i : i + chunk_size] for i in range(0, len(text), chunk_size)
        ] or [""]
        return self.stream_assistant_chunks(chunks, delay_s=delay_s, finish_item=True)

    def send_function_call(
        self, call_id: str, name: str, arguments: dict[str, Any]
    ) -> None:
        self.send_event(
            {
                "type": "response.output_item.done",
                "item": {
                    "type": "function_call",
                    "id": make_id("fc"),
                    "call_id": call_id,
                    "name": name,
                    "arguments": json.dumps(
                        arguments, ensure_ascii=False, separators=(",", ":")
                    ),
                },
            }
        )

    def send_custom_tool_call(self, call_id: str, name: str, input_text: str) -> None:
        self.send_event(
            {
                "type": "response.output_item.done",
                "item": {
                    "type": "custom_tool_call",
                    "id": make_id("ctc"),
                    "call_id": call_id,
                    "name": name,
                    "input": input_text,
                },
            }
        )

    def send_completed(
        self, *, input_tokens: int | None = None, output_tokens: int = 64
    ) -> None:
        in_tokens = self.input_tokens if input_tokens is None else input_tokens
        cached_tokens = in_tokens // 2
        total_out = output_tokens + self.reasoning_tokens
        self.send_event(
            {
                "type": "response.completed",
                "response": {
                    "id": self.response_id,
                    "usage": {
                        "input_tokens": in_tokens,
                        "input_tokens_details": {"cached_tokens": cached_tokens},
                        "output_tokens": total_out,
                        "output_tokens_details": {
                            "reasoning_tokens": self.reasoning_tokens
                        },
                        "total_tokens": in_tokens + total_out,
                    },
                },
            }
        )

    def send_incomplete(self, reason: str = "max_output_tokens") -> None:
        self.send_event(
            {
                "type": "response.incomplete",
                "response": {
                    "id": self.response_id,
                    "incomplete_details": {"reason": reason},
                },
            }
        )


class AnthropicSseWriter:
    """Emits Anthropic Messages API SSE (`POST /v1/messages`) frames."""

    def __init__(
        self,
        handler: BaseHTTPRequestHandler,
        message_id: str,
        model: str,
        *,
        encrypted: bool = True,
        input_tokens: int = 128,
    ) -> None:
        self._handler = handler
        self.response_id = message_id
        self.model = model
        self.encrypted = encrypted
        self.input_tokens = input_tokens
        self.reasoning_tokens = 0
        self.headers_sent = False
        self._block_index = 0
        self._has_tool_use = False

    def _split_input_tokens(self) -> tuple[int, int, int]:
        cache_read = self.input_tokens // 2
        cache_create = self.input_tokens // 8
        uncached = max(1, self.input_tokens - cache_read - cache_create)
        return uncached, cache_read, cache_create

    def start(self) -> None:
        if self.headers_sent:
            return
        self._handler.send_response(HTTPStatus.OK)
        self._handler.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self._handler.send_header("Cache-Control", "no-cache")
        self._handler.send_header("Connection", "close")
        self._handler.end_headers()
        self.headers_sent = True
        if self.encrypted:
            uncached, cache_read, cache_create = self._split_input_tokens()
            start_usage = {
                "input_tokens": uncached,
                "cache_read_input_tokens": cache_read,
                "cache_creation_input_tokens": cache_create,
                "output_tokens": 0,
            }
        else:
            # Mirror open-source Anthropic-compatible gateways that emit 0 in
            # message_start and deliver final input/cache counts in message_delta.
            start_usage = {
                "input_tokens": 0,
                "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0,
                "output_tokens": 0,
            }
        self.send_event(
            "message_start",
            {
                "type": "message_start",
                "message": {
                    "id": self.response_id,
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": self.model,
                    "stop_reason": None,
                    "stop_sequence": None,
                    "usage": start_usage,
                },
            },
        )

    def send_event(self, event_name: str, payload: dict[str, Any]) -> None:
        frame = (
            f"event: {event_name}\n"
            f"data: {json.dumps(payload, ensure_ascii=False, separators=(',', ':'))}\n\n"
        )
        try:
            self._handler.wfile.write(frame.encode("utf-8"))
            self._handler.wfile.flush()
        except (
            BrokenPipeError,
            ConnectionResetError,
            ConnectionAbortedError,
            OSError,
        ) as err:
            raise ClientDisconnectedError(str(err)) from err

    def send_reasoning(
        self,
        summary: str,
        *,
        content_type: str = "reasoning_text",
        omit_summary: bool = False,
    ) -> None:
        _ = (content_type, omit_summary)
        self.reasoning_tokens += max(16, (len(summary) + 3) // 4)
        idx = self._block_index
        self._block_index += 1
        self.send_event(
            "content_block_start",
            {
                "type": "content_block_start",
                "index": idx,
                "content_block": {"type": "thinking", "thinking": ""},
            },
        )
        if summary:
            self.send_event(
                "content_block_delta",
                {
                    "type": "content_block_delta",
                    "index": idx,
                    "delta": {"type": "thinking_delta", "thinking": summary},
                },
            )
        if self.encrypted:
            self.send_event(
                "content_block_delta",
                {
                    "type": "content_block_delta",
                    "index": idx,
                    "delta": {
                        "type": "signature_delta",
                        "signature": sign_anthropic_thinking(summary),
                    },
                },
            )
        self.send_event(
            "content_block_stop",
            {"type": "content_block_stop", "index": idx},
        )

    def send_redacted_reasoning(self, note: str) -> None:
        if not self.encrypted:
            return
        self.reasoning_tokens += max(16, (len(note) + 3) // 4)
        idx = self._block_index
        self._block_index += 1
        self.send_event(
            "content_block_start",
            {
                "type": "content_block_start",
                "index": idx,
                "content_block": {
                    "type": "redacted_thinking",
                    "data": encrypt_anthropic_redacted_thinking(note),
                },
            },
        )
        self.send_event(
            "content_block_stop",
            {"type": "content_block_stop", "index": idx},
        )

    def stream_assistant_chunks(
        self,
        chunks: list[str],
        *,
        delay_s: float = 0.0,
        finish_item: bool = True,
        on_chunk_sent: Any = None,
    ) -> str:
        idx = self._block_index
        self._block_index += 1
        self.send_event(
            "content_block_start",
            {
                "type": "content_block_start",
                "index": idx,
                "content_block": {"type": "text", "text": ""},
            },
        )
        for chunk_idx, chunk in enumerate(chunks, start=1):
            self.send_event(
                "content_block_delta",
                {
                    "type": "content_block_delta",
                    "index": idx,
                    "delta": {"type": "text_delta", "text": chunk},
                },
            )
            if on_chunk_sent is not None:
                on_chunk_sent(chunk_idx, chunk)
            if delay_s > 0 and chunk_idx < len(chunks):
                time.sleep(delay_s)

        if finish_item:
            self.send_event(
                "content_block_stop",
                {"type": "content_block_stop", "index": idx},
            )
        return f"{self.response_id}-text-{idx}"

    def send_assistant_text(
        self, text: str, *, chunk_size: int = 80, delay_s: float = 0.01
    ) -> str:
        chunks = [
            text[i : i + chunk_size] for i in range(0, len(text), chunk_size)
        ] or [""]
        return self.stream_assistant_chunks(chunks, delay_s=delay_s, finish_item=True)

    def send_function_call(
        self, call_id: str, name: str, arguments: dict[str, Any]
    ) -> None:
        self._has_tool_use = True
        idx = self._block_index
        self._block_index += 1
        self.send_event(
            "content_block_start",
            {
                "type": "content_block_start",
                "index": idx,
                "content_block": {
                    "type": "tool_use",
                    "id": call_id,
                    "name": name,
                    "input": {},
                },
            },
        )
        args_json = json.dumps(arguments, ensure_ascii=False, separators=(",", ":"))
        self.send_event(
            "content_block_delta",
            {
                "type": "content_block_delta",
                "index": idx,
                "delta": {"type": "input_json_delta", "partial_json": args_json},
            },
        )
        self.send_event(
            "content_block_stop",
            {"type": "content_block_stop", "index": idx},
        )

    def send_custom_tool_call(self, call_id: str, name: str, input_text: str) -> None:
        self.send_function_call(call_id, name, {"input": input_text})

    def send_completed(
        self, *, input_tokens: int | None = None, output_tokens: int = 64
    ) -> None:
        if input_tokens is not None:
            self.input_tokens = input_tokens
        stop_reason = "tool_use" if self._has_tool_use else "end_turn"
        total_out = output_tokens + self.reasoning_tokens
        if self.encrypted:
            delta_usage: dict[str, Any] = {"output_tokens": total_out}
        else:
            uncached, cache_read, cache_create = self._split_input_tokens()
            delta_usage = {
                "input_tokens": uncached,
                "cache_read_input_tokens": cache_read,
                "cache_creation_input_tokens": cache_create,
                "output_tokens": total_out,
            }
        self.send_event(
            "message_delta",
            {
                "type": "message_delta",
                "delta": {"stop_reason": stop_reason, "stop_sequence": None},
                "usage": delta_usage,
            },
        )
        self.send_event("message_stop", {"type": "message_stop"})

    def send_incomplete(self, reason: str = "max_tokens") -> None:
        _ = reason
        self.send_event(
            "message_delta",
            {
                "type": "message_delta",
                "delta": {"stop_reason": "max_tokens", "stop_sequence": None},
                "usage": {"output_tokens": 32},
            },
        )
        self.send_event("message_stop", {"type": "message_stop"})


@dataclass
class ServerConfig:
    host: str = DEFAULT_HOST
    port: int = DEFAULT_PORT
    model: str = DEFAULT_MODEL
    reasoning_mode: str = "auto"
    chunk_delay: float = 0.35
    bg_sleep_seconds: int = 14
    verbose: bool = False


class ScenarioEngine:
    def __init__(self, config: ServerConfig, auditor: ConversationAuditor) -> None:
        self.config = config
        self.auditor = auditor

    def select_scenario(self, parsed: ParsedRequest) -> tuple[str, list[str]]:
        prompt = parsed.latest_prompt.strip()
        lower = prompt.lower()
        tokens = prompt.split()
        first = tokens[0].lower().lstrip("/") if tokens else ""

        explicit_aliases: dict[str, str] = {
            "help": "help",
            "edit": "edit",
            "edit1": "edit",
            "edit2": "edit2",
            "patch": "edit",
            "bg-timeout": "bg-timeout",
            "timeout": "bg-timeout",
            "long": "bg-timeout",
            "bg-kill": "bg-kill",
            "kill": "bg-kill",
            "subagent": "subagent",
            "subagents": "subagent",
            "agents": "subagent",
            "subagent-kill": "subagent-kill",
            "slow": "slow",
            "interrupt": "slow",
            "stream-drop": "stream-drop",
            "drop": "stream-drop",
            "stream-drop-once": "stream-drop-once",
            "stream-incomplete": "stream-incomplete",
            "incomplete": "stream-incomplete",
            "plan": "plan",
            "reasoning": "reasoning",
            "thinking": "reasoning",
            "echo": "echo",
        }
        if first in explicit_aliases:
            return explicit_aliases[first], tokens[1:]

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

    def handle_subagent(self, parsed: ParsedRequest, sse: SseWriter) -> None:
        tag = parsed.subagent_tag or "fg"
        sse.start()
        if tag == "fg":
            if not parsed.current_turn_calls:
                sse.send_reasoning(
                    "Foreground subagent running a quick verification command."
                )
                call_id = make_id("call-sub-fg")
                sse.send_function_call(
                    call_id,
                    parsed.tools.shell_tool,
                    self._shell_args(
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
                    self._shell_args(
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
        self, parsed: ParsedRequest, audit: AuditReport, sse: SseWriter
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

        if scenario == "help":
            self._run_help(parsed, audit, turn_marker, sse)
        elif scenario == "edit":
            self._run_edit(parsed, audit, turn_marker, sse, version=1)
        elif scenario == "edit2":
            self._run_edit(parsed, audit, turn_marker, sse, version=2)
        elif scenario == "bg-timeout":
            self._run_bg_timeout(parsed, audit, turn_marker, sse)
        elif scenario == "bg-kill":
            self._run_bg_kill(parsed, audit, turn_marker, sse)
        elif scenario == "subagent":
            self._run_subagent(parsed, audit, turn_marker, sse)
        elif scenario == "subagent-kill":
            self._run_subagent_kill(parsed, audit, turn_marker, sse)
        elif scenario == "slow":
            self._run_slow_stream(parsed, audit, turn_marker, extra_args, sse)
        elif scenario == "stream-drop":
            self._run_stream_drop(parsed, audit, sse, drop_once=False)
        elif scenario == "stream-drop-once":
            self._run_stream_drop(parsed, audit, sse, drop_once=True)
        elif scenario == "stream-incomplete":
            self._run_stream_incomplete(parsed, sse)
        elif scenario == "plan":
            self._run_plan(parsed, audit, turn_marker, sse)
        elif scenario == "reasoning":
            self._run_reasoning(parsed, audit, turn_marker, sse)
        else:
            self._run_echo(parsed, audit, turn_marker, sse)

    def _shell_args(
        self,
        caps: ToolCapabilities,
        cmd: str,
        *,
        yield_time_ms: int | None = None,
        run_in_background: bool | None = None,
    ) -> dict[str, Any]:
        args: dict[str, Any] = {caps.shell_arg_key: cmd}
        if caps.shell_tool == "exec_command":
            if yield_time_ms is not None:
                args["yield_time_ms"] = yield_time_ms
            if run_in_background is not None:
                args["run_in_background"] = run_in_background
        return args

    def _send_apply_patch(
        self,
        parsed: ParsedRequest,
        sse: SseWriter,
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
                self._shell_args(
                    parsed.tools,
                    f"python -c \"open('{DEMO_ARTIFACT_FILE}','w',encoding='utf-8').write('{escaped}')\"",
                ),
            )

    def _run_help(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: SseWriter,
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
            "   `help`, `edit`, `edit2`, `bg-timeout`, `bg-kill`, `subagent`, `subagent-kill`,\n"
            "   `slow [chunks] [delay_s]`, `stream-drop`, `stream-drop-once`, `stream-incomplete`,\n"
            "   `plan`, `reasoning`, `echo <text>`\n\n"
            f"Detected tools: {', '.join(parsed.tools.tool_names) or '(none)'}\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_assistant_text(text)
        sse.send_completed()

    def _run_edit(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: SseWriter,
        *,
        version: int,
    ) -> None:
        sse.start()
        if not parsed.current_turn_calls:
            sse.send_reasoning(
                f"Scenario edit (v{version}): writing {DEMO_ARTIFACT_FILE} via apply_patch."
            )
            call_id = make_id(f"call-edit-v{version}")
            self.auditor.record_emitted_marker(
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
            self._send_apply_patch(parsed, sse, call_id, patch)
            sse.send_completed()
            return

        if version == 2 and len(parsed.current_turn_calls) == 1:
            call_id = make_id("call-verify-v2")
            self.auditor.record_emitted_marker(
                parsed.session_key, parsed.turn_index, call_id
            )
            sse.send_function_call(
                call_id,
                parsed.tools.shell_tool,
                self._shell_args(
                    parsed.tools,
                    f"python -c \"print(open('{DEMO_ARTIFACT_FILE}', encoding='utf-8').read().strip())\"",
                ),
            )
            sse.send_completed()
            return

        last_call = parsed.current_turn_calls[-1]
        last_out = parsed.current_turn_outputs.get(
            last_call.call_id, "(missing output)"
        )
        text = (
            f"[{turn_marker}] Scenario `edit` (v{version}) completed.\n"
            f"- File: `{DEMO_ARTIFACT_FILE}`\n"
            f"- Last tool output:\n```\n{last_out.strip()}\n```\n"
            "Tip: You can rewind before this turn later (`Esc Esc`) to verify file rollback + history integrity.\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_assistant_text(text)
        sse.send_completed()

    def _run_bg_timeout(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: SseWriter,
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
            sleep_s = max(self.config.bg_sleep_seconds, 12)
            sse.send_reasoning(
                f"Scenario bg-timeout: running {sleep_s}s command with 10000ms yield timeout to trigger auto-backgrounding."
            )
            call_id = make_id("call-bg-timeout")
            self.auditor.record_emitted_marker(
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
                self._shell_args(parsed.tools, cmd, yield_time_ms=10000),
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

    def _run_bg_kill(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: SseWriter,
    ) -> None:
        sse.start()
        # Step 1: start a long background command immediately.
        if not parsed.current_turn_calls:
            sse.send_reasoning(
                "Scenario bg-kill: launching a 120s background command to terminate via task_stop."
            )
            call_id = make_id("call-bg-start")
            self.auditor.record_emitted_marker(
                parsed.session_key, parsed.turn_index, call_id
            )
            cmd = "python -c \"import time; print('bg-kill-target-started', flush=True); time.sleep(120)\""
            sse.send_function_call(
                call_id,
                parsed.tools.shell_tool,
                self._shell_args(parsed.tools, cmd, run_in_background=True),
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
                self.auditor.record_emitted_marker(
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

    def _run_subagent(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: SseWriter,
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
            self.auditor.record_emitted_marker(
                parsed.session_key, parsed.turn_index, fg_call_id
            )
            self.auditor.record_emitted_marker(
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

    def _run_subagent_kill(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: SseWriter,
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
            self.auditor.record_emitted_marker(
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
            self.auditor.record_emitted_marker(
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

    def _run_slow_stream(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        extra_args: list[str],
        sse: SseWriter,
    ) -> None:
        total_chunks = 30
        delay_s = self.config.chunk_delay
        if len(extra_args) >= 1:
            try:
                total_chunks = max(2, min(200, int(extra_args[0])))
            except ValueError:
                pass
        if len(extra_args) >= 2:
            try:
                delay_s = max(0.02, min(5.0, float(extra_args[1])))
            except ValueError:
                pass

        stream_tag = f"STREAM_MARKER_{uuid.uuid4().hex[:6]}"
        sse.start()
        sse.send_reasoning(
            f"Scenario slow: streaming {total_chunks} chunks ({delay_s:.2f}s each). Press Esc mid-stream to test interruption & rewind!"
        )

        chunks = [
            f"[{turn_marker}] Scenario `slow` ({total_chunks} chunks @ {delay_s:.2f}s)\n"
            "Press `Esc` RIGHT NOW to interrupt streaming halfway, then press `Esc Esc` (or `/rewind`) "
            "to rewind and re-send any prompt!\n\n"
        ]
        for i in range(1, total_chunks + 1):
            chunks.append(
                f"[{stream_tag}:chunk-{i:02d}/{total_chunks:02d}] streaming token payload...\n"
            )
        chunks.append(
            "\nStream completed without interruption!\n" + audit.format_inline_block()
        )

        sent_count = 0

        def on_sent(idx: int, _chunk: str) -> None:
            nonlocal sent_count
            sent_count = idx

        try:
            sse.stream_assistant_chunks(
                chunks, delay_s=delay_s, finish_item=True, on_chunk_sent=on_sent
            )
            sse.send_completed()
        except ClientDisconnectedError:
            # Record stream_tag as an interrupted marker so post-rewind audit verifies zero leakage!
            self.auditor.record_emitted_marker(
                parsed.session_key,
                parsed.turn_index,
                stream_tag,
                interrupted=True,
            )
            print(
                f"[{utc_now()}] [CLIENT INTERRUPTED STREAM] req=#{parsed.req_num} "
                f"closed after {sent_count}/{len(chunks)} chunks (marker={stream_tag})",
                flush=True,
            )

    def _run_stream_drop(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        sse: SseWriter,
        *,
        drop_once: bool,
    ) -> None:
        drop_key = f"turn-{parsed.turn_index}:{parsed.latest_prompt}"
        if drop_once and not self.auditor.should_drop_once(
            parsed.session_key, drop_key
        ):
            # Second attempt after Codex retry succeeds!
            sse.start()
            sse.send_assistant_text(
                f"[stream-drop-once] Retry succeeded after simulated mid-stream disconnect!\n"
                f"{audit.format_inline_block()}"
            )
            sse.send_completed()
            return

        drop_marker = f"DROP_MARKER_{uuid.uuid4().hex[:6]}"
        self.auditor.record_emitted_marker(
            parsed.session_key,
            parsed.turn_index,
            drop_marker,
            interrupted=True,
        )
        sse.start()
        sse.send_reasoning(
            "Scenario stream-drop: emitting partial chunks then dropping TCP socket mid-stream."
        )
        chunks = [
            f"[{drop_marker}:partial-{i:02d}/08] half-streamed content before server drop...\n"
            for i in range(1, 9)
        ]
        try:
            sse.stream_assistant_chunks(chunks, delay_s=0.12, finish_item=False)
        except ClientDisconnectedError:
            return
        print(
            f"[{utc_now()}] [SERVER SIMULATED MID-STREAM DROP] req=#{parsed.req_num} "
            f"marker={drop_marker} (closing connection without response.completed)",
            flush=True,
        )
        # Close handler socket abruptly without sending response.completed!

    def _run_stream_incomplete(self, parsed: ParsedRequest, sse: SseWriter) -> None:
        inc_marker = f"INCOMPLETE_MARKER_{uuid.uuid4().hex[:6]}"
        self.auditor.record_emitted_marker(
            parsed.session_key,
            parsed.turn_index,
            inc_marker,
            interrupted=True,
        )
        sse.start()
        sse.send_reasoning(
            "Scenario stream-incomplete: streaming partial chunks then response.incomplete."
        )
        chunks = [
            f"[{inc_marker}:part-{i:02d}/06] partial output before response.incomplete...\n"
            for i in range(1, 7)
        ]
        try:
            sse.stream_assistant_chunks(chunks, delay_s=0.1, finish_item=False)
            sse.send_incomplete("max_output_tokens")
        except ClientDisconnectedError:
            return
        print(
            f"[{utc_now()}] [SERVER SENT response.incomplete] req=#{parsed.req_num} marker={inc_marker}",
            flush=True,
        )

    def _run_plan(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: SseWriter,
    ) -> None:
        sse.start()
        if not parsed.current_turn_calls and parsed.tools.has_update_plan:
            call_id = make_id("call-plan")
            self.auditor.record_emitted_marker(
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

    def _run_reasoning(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: Any,
    ) -> None:
        sse.start()
        if not parsed.current_turn_calls:
            sse.send_reasoning(
                f"Scenario reasoning ({parsed.reasoning_mode}) turn={parsed.turn_index} step=1"
            )
            if parsed.reasoning_mode == "anthropic_encrypted":
                sse.send_redacted_reasoning(f"redacted turn={parsed.turn_index} step=1")
            call_id = make_id("call-reasoning")
            self.auditor.record_emitted_marker(
                parsed.session_key, parsed.turn_index, call_id
            )
            sse.send_function_call(
                call_id,
                parsed.tools.shell_tool,
                self._shell_args(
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

    def _run_echo(
        self,
        parsed: ParsedRequest,
        audit: AuditReport,
        turn_marker: str,
        sse: Any,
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


class FakeLlmHttpServer(ThreadingHTTPServer):
    allow_reuse_address = True
    daemon_threads = True

    def __init__(
        self,
        server_address: tuple[str, int],
        config: ServerConfig,
        auditor: ConversationAuditor,
        engine: ScenarioEngine,
    ) -> None:
        self.fake_config = config
        self.auditor = auditor
        self.engine = engine
        super().__init__(server_address, FakeLlmRequestHandler)


class FakeLlmRequestHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server: FakeLlmHttpServer

    def log_message(self, format: str, *args: Any) -> None:
        # Suppress default noisy BaseHTTPRequestHandler stderr logging.
        return

    def _send_json(self, status: HTTPStatus, payload: Any) -> None:
        encoded = json.dumps(payload, ensure_ascii=False, indent=2).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(encoded)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(encoded)
        self.wfile.flush()

    def do_GET(self) -> None:
        path = self.path.split("?", 1)[0]
        if path in ("/health", "/_fake/health"):
            records = self.server.auditor.snapshot_records()
            self._send_json(
                HTTPStatus.OK,
                {"status": "ok", "requests": len(records)},
            )
            return
        if path == "/_fake/audit":
            records = self.server.auditor.snapshot_records()
            self._send_json(
                HTTPStatus.OK,
                {
                    "requests": len(records),
                    "all_passed": all(r["audit"]["passed"] for r in records),
                    "rewinds": [r for r in records if r["audit"]["rewind_detected"]],
                    "records": records,
                },
            )
            return
        self._send_json(HTTPStatus.NOT_FOUND, {"error": f"Unknown path: {path}"})

    def do_POST(self) -> None:
        path = self.path.split("?", 1)[0]
        if path == "/_fake/reset":
            self.server.auditor.reset()
            self._send_json(HTTPStatus.OK, {"status": "reset"})
            return

        if path not in (
            "/v1/responses",
            "/responses",
            "/v1/encrypted/responses",
            "/encrypted/responses",
            "/v1/unencrypted/responses",
            "/unencrypted/responses",
            "/v1/responses/compact",
            "/responses/compact",
            "/v1/encrypted/responses/compact",
            "/v1/unencrypted/responses/compact",
            "/v1/messages",
            "/messages",
            "/v1/encrypted/messages",
            "/encrypted/messages",
            "/v1/unencrypted/messages",
            "/unencrypted/messages",
        ):
            self._send_json(
                HTTPStatus.NOT_FOUND, {"error": f"Unknown endpoint: {path}"}
            )
            return

        content_length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(content_length) if content_length > 0 else b"{}"
        try:
            body = json.loads(raw.decode("utf-8"))
        except json.JSONDecodeError as err:
            self._send_json(HTTPStatus.BAD_REQUEST, {"error": f"Invalid JSON: {err}"})
            return

        if path.endswith("/compact"):
            self._send_json(
                HTTPStatus.OK,
                {
                    "output": [
                        {
                            "type": "message",
                            "role": "assistant",
                            "content": [
                                {
                                    "type": "output_text",
                                    "text": "[FakeServer Compacted Summary] Previous turns summarized.",
                                }
                            ],
                        }
                    ]
                },
            )
            return

        req_num = self.server.auditor.next_req_num()
        headers_lower = {k.lower(): v for k, v in self.headers.items()}
        is_anthropic = path.endswith("/messages")
        api_style = "anthropic_style" if is_anthropic else "openai_style"
        reasoning_mode, reasoning_encrypted = resolve_reasoning_mode(
            path,
            api_style,
            body,
            self.server.fake_config.reasoning_mode,
        )
        estimated_input_tokens = estimate_request_input_tokens(raw)
        if is_anthropic:
            parsed = parse_anthropic_request(
                req_num,
                headers_lower,
                body,
                reasoning_mode=reasoning_mode,
                reasoning_encrypted=reasoning_encrypted,
                estimated_input_tokens=estimated_input_tokens,
            )
            sse: Any = AnthropicSseWriter(
                self,
                make_id("msg"),
                parsed.model,
                encrypted=reasoning_encrypted,
                input_tokens=estimated_input_tokens,
            )
        else:
            parsed = parse_request(
                req_num,
                headers_lower,
                body,
                reasoning_mode=reasoning_mode,
                reasoning_encrypted=reasoning_encrypted,
                estimated_input_tokens=estimated_input_tokens,
            )
            sse = SseWriter(
                self,
                make_id("resp"),
                encrypted=reasoning_encrypted,
                input_tokens=estimated_input_tokens,
            )

        if self.server.fake_config.verbose:
            print(
                f"  [verbose req=#{req_num}] model={parsed.model} subagent={parsed.subagent_tag} "
                f"items={parsed.item_counts} prompts={[p for _, p in parsed.user_turns]}",
                flush=True,
            )

        try:
            if parsed.subagent_tag is not None:
                print(
                    f"[{utc_now()}] req=#{req_num} [SUBAGENT:{parsed.subagent_tag}] "
                    f"calls={len(parsed.current_turn_calls)}",
                    flush=True,
                )
                self.server.engine.handle_subagent(parsed, sse)
            else:
                audit = self.server.auditor.audit_request(parsed)
                if audit.rewind_detected:
                    print(
                        f"  *** REWIND AUDIT ({'PASS' if audit.passed else 'FAIL'}) *** "
                        f"turns {audit.rewind_from_turns} -> {audit.rewind_to_turns} | "
                        f"prefix_ok={audit.prefix_ok} | "
                        f"orphan_calls={audit.orphan_tool_calls} | "
                        f"orphan_outputs={audit.orphan_tool_outputs} | "
                        f"leaked_future={audit.leaked_future_markers} | "
                        f"leaked_interrupted={audit.leaked_interrupted_markers}",
                        flush=True,
                    )
                self.server.engine.handle_main(parsed, audit, sse)
        except ClientDisconnectedError:
            print(
                f"[{utc_now()}] req=#{req_num} client disconnected mid-response",
                flush=True,
            )


def render_codex_config(
    host: str,
    port: int,
    model: str,
    *,
    api_style: str = "openai_style",
    reasoning_mode: str = "auto",
) -> str:
    provider_id = "fake_anthropic" if api_style == "anthropic_style" else "fake_local"
    provider_name = (
        "Fake Local Anthropic Server"
        if api_style == "anthropic_style"
        else "Fake Local OpenAI Server"
    )
    path_suffix = (
        f"/{reasoning_mode}" if reasoning_mode in ("encrypted", "unencrypted") else ""
    )
    return (
        f'model = "{model}"\n'
        f'model_provider = "{provider_id}"\n'
        "\n"
        f"[model_providers.{provider_id}]\n"
        f'name = "{provider_name}"\n'
        f'type = "{api_style}"\n'
        f'base_url = "http://{host}:{port}/v1{path_suffix}"\n'
        'wire_api = "responses"\n'
        "requires_openai_auth = false\n"
        "stream_max_retries = 0\n"
        "request_max_retries = 0\n"
    )


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "Fake dual-protocol LLM server (OpenAI Responses API + Anthropic Messages API)\n"
            "for end-to-end testing of Codex CLI (long-running commands, subagents, interrupts, rewind,\n"
            "and encrypted/unencrypted reasoning across OpenAI & Anthropic protocols)."
        ),
        formatter_class=argparse.RawTextHelpFormatter,
    )
    parser.add_argument(
        "--host", default=DEFAULT_HOST, help=f"Bind host (default: {DEFAULT_HOST})"
    )
    parser.add_argument(
        "--port",
        type=int,
        default=DEFAULT_PORT,
        help=f"Bind port (default: {DEFAULT_PORT}; 0 for random free port)",
    )
    parser.add_argument(
        "--model",
        default=DEFAULT_MODEL,
        help=f"Model slug written to generated config.toml (default: {DEFAULT_MODEL})",
    )
    parser.add_argument(
        "--style",
        choices=("openai", "anthropic"),
        default="openai",
        help="API style written to config.toml when using --write-config (server always serves BOTH).",
    )
    parser.add_argument(
        "--reasoning-mode",
        choices=("auto", "encrypted", "unencrypted"),
        default="auto",
        help=(
            "Reasoning wire format mode (default: auto).\n"
            "  auto:        OpenAI checks `include` for reasoning.encrypted_content;\n"
            "               Anthropic checks model slug for open-source hints.\n"
            "  encrypted:   OpenAI encrypted_content / Anthropic signed thinking + redacted_thinking.\n"
            "  unencrypted: OpenAI plaintext reasoning / Anthropic unsigned thinking."
        ),
    )
    parser.add_argument(
        "--write-config",
        type=Path,
        default=None,
        help="Write a ready-to-use isolated CODEX_HOME config.toml into this directory.",
    )
    parser.add_argument(
        "--chunk-delay",
        type=float,
        default=0.35,
        help="Per-chunk delay in seconds for the `slow` scenario (default: 0.35).",
    )
    parser.add_argument(
        "--bg-sleep",
        type=int,
        default=14,
        help="Command runtime in seconds for `bg-timeout` (default: 14, yield_time_ms=10000).",
    )
    parser.add_argument(
        "--log-file",
        type=Path,
        default=None,
        help="Optional JSONL path to append every incoming request & audit report.",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="Print detailed item counts and prompt history for every incoming request.",
    )
    return parser


def main() -> int:
    args = build_arg_parser().parse_args()
    config = ServerConfig(
        host=args.host,
        port=args.port,
        model=args.model,
        reasoning_mode=args.reasoning_mode,
        chunk_delay=args.chunk_delay,
        bg_sleep_seconds=args.bg_sleep,
        verbose=args.verbose,
    )
    auditor = ConversationAuditor(log_file=args.log_file)
    engine = ScenarioEngine(config, auditor)

    try:
        server = FakeLlmHttpServer((config.host, config.port), config, auditor, engine)
    except OSError as err:
        sys.stderr.write(
            f"[fake-llm] failed to bind http://{config.host}:{config.port}: {err}\n"
        )
        return 2

    bound_port = server.server_address[1]
    selected_style = "anthropic_style" if args.style == "anthropic" else "openai_style"
    config_toml = render_codex_config(
        config.host,
        bound_port,
        config.model,
        api_style=selected_style,
        reasoning_mode=config.reasoning_mode,
    )
    alt_style = (
        "openai_style" if selected_style == "anthropic_style" else "anthropic_style"
    )
    alt_config_toml = render_codex_config(
        config.host,
        bound_port,
        config.model,
        api_style=alt_style,
        reasoning_mode=config.reasoning_mode,
    )

    if args.write_config is not None:
        args.write_config.mkdir(parents=True, exist_ok=True)
        cfg_path = args.write_config / "config.toml"
        cfg_path.write_text(config_toml, encoding="utf-8", newline="\n")
        print(
            f"[fake-llm] wrote isolated Codex config ({selected_style}) to: {cfg_path}",
            flush=True,
        )
        repo_models = (
            Path(__file__).resolve().parent.parent
            / "crates"
            / "models-manager"
            / "models.json"
        )
        if repo_models.is_file():
            dst_models = args.write_config / "models.json"
            if not dst_models.exists():
                dst_models.write_text(
                    repo_models.read_text(encoding="utf-8"),
                    encoding="utf-8",
                    newline="\n",
                )
                print(
                    f"[fake-llm] copied reference catalog to: {dst_models}", flush=True
                )

    print(
        f"[fake-llm] OpenAI Responses API:   http://{config.host}:{bound_port}/v1/responses",
        flush=True,
    )
    print(
        f"[fake-llm] Anthropic Messages API: http://{config.host}:{bound_port}/v1/messages",
        flush=True,
    )
    print(
        f"[fake-llm] Audit API:              http://{config.host}:{bound_port}/_fake/audit",
        flush=True,
    )
    print(f"\n--- config.toml ({selected_style}) ---", flush=True)
    print(config_toml, end="", flush=True)
    print(f"\n--- config.toml ({alt_style}) ---", flush=True)
    print(alt_config_toml, end="", flush=True)
    print("--------------------------------------", flush=True)
    if args.write_config is not None:
        resolved = args.write_config.resolve()
        print("\nLaunch Codex CLI (PowerShell):", flush=True)
        print(
            f'  $env:CODEX_HOME="{resolved}"; .\\target\\release\\codex.exe', flush=True
        )
        print("Launch Codex CLI (bash/zsh):", flush=True)
        print(f'  CODEX_HOME="{resolved}" ./target/release/codex', flush=True)
    print(
        "\nSend `help` in Codex for the full scenario list, or send any prompt to step through the fixed flow.\n",
        flush=True,
    )

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n[fake-llm] shutting down.", flush=True)
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
