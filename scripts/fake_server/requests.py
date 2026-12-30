from dataclasses import dataclass, field
from typing import Any

CONTEXTUAL_USER_PREFIXES = (
    "<environment_context>",
    "<permissions instructions>",
    "<user_instructions>",
    "<collaboration_mode>",
    "<skills_instructions>",
    "<task-notification>",
    "<codex_internal_context ",
    "<turn_aborted>",
    "<INSTRUCTIONS>",
    "# AGENTS.md",
    "<apps_instructions>",
    "<realtime_conversation>",
    "<subagent_notification>",
    "<memory_context>",
    "<system_reminder>",
)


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
            if isinstance(item, dict) and item.get("type") in (
                "additional_tools",
                "tool_search_output",
            ):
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
