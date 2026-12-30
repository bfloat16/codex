import re
from typing import Any

from scripts.fake_server.claude import (
    ADAPTIVE_ONLY,
    ALWAYS_THINKING,
    COMPACT_BETA,
    NO_PREFILL,
    web_search_blocks,
    web_test_enabled,
)
from scripts.fake_server.reasoning import verify_anthropic_compaction
from scripts.fake_server.requests import is_contextual_user_text


def require(condition: Any, message: str) -> None:
    if not condition:
        raise ValueError(message)


def nonempty(value: Any) -> bool:
    return isinstance(value, str) and bool(value.strip())


def objects(items: Any, field: str) -> list[dict]:
    require(
        isinstance(items, list) and all(isinstance(i, dict) for i in items),
        f"{field} must be an array of objects",
    )
    return items


def validate_messages(body: dict, betas: frozenset[str] = frozenset()) -> None:
    limit = body.get("max_tokens")
    require(
        type(limit) is int and limit >= 0, "max_tokens must be a nonnegative integer"
    )
    config = body.get("output_config", {})
    require(
        isinstance(config, dict)
        and config.get("effort") in (None, "low", "medium", "high", "xhigh", "max"),
        "Invalid output_config.effort",
    )
    if config.get("format") is not None:
        fmt = config["format"]
        require(
            isinstance(fmt, dict)
            and fmt.get("type") == "json_schema"
            and isinstance(fmt.get("schema"), dict),
            "Invalid output_config.format",
        )
    thinking = body.get("thinking", {"type": "disabled"})
    require(isinstance(thinking, dict), "thinking must be an object")
    kind = thinking.get("type")
    require(
        kind in ("enabled", "adaptive", "disabled", "between_tools"),
        "Invalid thinking.type",
    )
    if body["model"] in ALWAYS_THINKING and "thinking" in body:
        require(kind != "disabled", "This model requires adaptive thinking")
    if kind == "between_tools":
        require(body["model"] == "claude-sonnet-5-5", "Unsupported between_tools model")
    if kind == "enabled":
        budget = thinking.get("budget_tokens")
        require(
            type(budget) is int and 1024 <= budget < limit,
            "thinking.budget_tokens must be >= 1024 and < max_tokens",
        )
        require(
            body["model"] not in ADAPTIVE_ONLY,
            "Use adaptive thinking for this model",
        )
    else:
        require(
            "budget_tokens" not in thinking, "budget_tokens requires enabled thinking"
        )
    if "display" in thinking:
        require(
            kind in ("enabled", "adaptive")
            and thinking["display"] in ("omitted", "summarized", None),
            "Invalid thinking.display",
        )
    if "stop_sequences" in body:
        sequences = body["stop_sequences"]
        require(
            isinstance(sequences, list)
            and all(isinstance(s, str) and s for s in sequences),
            "stop_sequences must contain nonempty strings",
        )
    if not isinstance(body.get("system", ""), str):
        for part in objects(body["system"], "system"):
            require(
                part.get("type") == "text" and isinstance(part.get("text"), str),
                "Invalid system block",
            )
    messages = objects(body.get("messages"), "messages")
    require(messages, "messages must not be empty")
    compact = "compaction" in body
    if compact:
        option = body["compaction"]
        require(
            COMPACT_BETA in betas, f"compaction requires anthropic-beta: {COMPACT_BETA}"
        )
        require(
            isinstance(option, dict)
            and option.get("type") == "summarize"
            and option.keys() <= {"type", "instructions"}
            and isinstance(option.get("instructions"), (str, type(None))),
            "Invalid compaction configuration",
        )
        require(
            "context_management" not in body
            and "stop_sequences" not in body
            and "format" not in config
            and body.get("tool_choice", {}).get("type") not in ("any", "tool"),
            "Incompatible compaction parameters",
        )
    pending = set()
    prompt = ""
    for message_idx, message in enumerate(messages):
        role, content = message.get("role"), message.get("content")
        require(role in ("user", "assistant"), "Invalid messages role")
        blocks = (
            [{"type": "text", "text": content}]
            if isinstance(content, str)
            else objects(content, "content")
        )
        require(blocks, "Empty message content")
        calls = set()
        web_calls = set()
        for block_idx, block in enumerate(blocks):
            kind = block.get("type")
            require(nonempty(kind), "Missing block type")
            if kind == "tool_result":
                key = block.get("tool_use_id")
                require(
                    role == "user" and nonempty(key) and key in pending,
                    "tool_result must match a preceding tool_use",
                )
                pending.remove(key)
                require(
                    not compact or block.get("status") != "running",
                    "Cannot compact running tools",
                )
                if not isinstance(block.get("content", ""), str):
                    objects(block["content"], "tool_result.content")
                continue
            require(not pending, "tool_result blocks must immediately follow tool_use")
            if kind == "text":
                require(nonempty(block.get("text")), "Invalid text block")
                if role == "user" and not is_contextual_user_text(block["text"]):
                    prompt = block["text"].strip()
            elif kind == "compaction":
                require(
                    COMPACT_BETA in betas,
                    f"compaction requires anthropic-beta: {COMPACT_BETA}",
                )
                require(
                    message_idx == block_idx == 0 and role == "assistant",
                    "compaction must be the first assistant block in messages",
                )
                summary, signature = block.get("content"), block.get("signature")
                require(
                    block.keys() <= {"type", "content", "signature", "cache_control"}
                    and nonempty(summary)
                    and nonempty(signature)
                    and verify_anthropic_compaction(summary, signature),
                    "Invalid compaction signature or content",
                )
            elif kind == "server_tool_use" and block.get("name") == "web_search":
                key = block.get("id")
                require(
                    role == "assistant"
                    and nonempty(key)
                    and key not in web_calls
                    and isinstance(block.get("input"), dict),
                    "Invalid web search call",
                )
                web_calls.add(key)
            elif kind == "web_search_tool_result":
                key = block.get("tool_use_id")
                require(
                    nonempty(key) and key in web_calls, "Unmatched web search result"
                )
                web_calls.remove(key)
                if prompt == "web-test":
                    require(
                        block == web_search_blocks(key)[1], "Invalid web search result"
                    )
            elif kind == "tool_use":
                key = block.get("id")
                require(
                    role == "assistant"
                    and nonempty(key)
                    and key not in calls
                    and nonempty(block.get("name"))
                    and isinstance(block.get("input"), dict),
                    "Invalid tool_use",
                )
                calls.add(key)
            elif kind in ("thinking", "redacted_thinking"):
                require(role == "assistant", "Thinking requires assistant role")
            elif kind in ("image", "document"):
                require(isinstance(block.get("source"), dict), "Missing media source")
            else:
                require(
                    kind
                    in (
                        "server_tool_use",
                        "search_result",
                        "container_upload",
                        "browser_state",
                    )
                    or kind.endswith("_tool_result"),
                    "Invalid Messages content type",
                )
        require(not pending, "Missing tool_result")
        require(not web_calls, "Missing web search result")
        pending = calls
    require(not pending, "Missing tool_result")
    if role == "assistant" and not compact:
        web = web_test_enabled(body, prompt)
        require(
            (not web and body["model"] not in NO_PREFILL)
            or (web and blocks == web_search_blocks(blocks[0].get("id"))),
            "This model does not allow assistant prefill",
        )


def validate_responses(body: dict) -> None:
    limit = body.get("max_output_tokens")
    require(
        limit is None or (type(limit) is int and limit >= 16),
        "max_output_tokens must be >= 16",
    )
    require("max_tokens" not in body, "Use max_output_tokens with Responses")
    require(
        body.get("parallel_tool_calls") is None
        or type(body["parallel_tool_calls"]) is bool,
        "parallel_tool_calls must be a boolean",
    )
    include = body.get("include")
    require(
        include is None or (isinstance(include, list) and all(map(nonempty, include))),
        "Invalid include",
    )
    reasoning = body.get("reasoning")
    if reasoning is not None:
        require(
            isinstance(reasoning, dict)
            and reasoning.get("effort")
            in (None, "none", "minimal", "low", "medium", "high", "xhigh", "max")
            and reasoning.get("summary") in (None, "auto", "concise", "detailed"),
            "Invalid reasoning",
        )
    items = body.get("input")
    if isinstance(items, str):
        return
    if items is None and body.get("previous_response_id"):
        return
    require(items or body.get("previous_response_id"), "Missing input")
    for item in objects(items, "input"):
        kind = item.get("type", "message" if "role" in item else "item_reference")
        require(nonempty(kind), "Invalid input item type")
        if kind == "message":
            require(
                item.get("role") in ("user", "assistant", "developer", "system"),
                "Invalid input role",
            )
            if not isinstance(item.get("content"), str):
                for part in objects(item.get("content"), "content"):
                    fmt = part.get("type")
                    if fmt in ("input_text", "output_text"):
                        require(isinstance(part.get("text"), str), "Missing text")
                    else:
                        require(
                            fmt
                            in (
                                "input_image",
                                "input_file",
                                "input_video",
                                "input_audio",
                                "refusal",
                            ),
                            "Invalid content type",
                        )
        elif kind == "item_reference":
            require(nonempty(item.get("id")), "Missing item reference id")
        elif kind == "additional_tools":
            objects(item.get("tools"), "additional_tools.tools")
        elif kind == "reasoning":
            for part in objects(item.get("summary", []), "reasoning.summary"):
                require(
                    part.get("type") == "summary_text"
                    and isinstance(part.get("text"), str),
                    "Invalid reasoning summary",
                )
        elif kind in (
            "function_call",
            "custom_tool_call",
            "function_call_output",
            "custom_tool_call_output",
        ):
            require(nonempty(item.get("call_id")), "Missing call_id")
            if kind.endswith("_output"):
                if not isinstance(item.get("output"), str):
                    objects(item.get("output"), "output")
            else:
                key = "arguments" if kind == "function_call" else "input"
                require(
                    nonempty(item.get("name")) and isinstance(item.get(key), str),
                    f"Invalid {kind}",
                )
        else:
            require(
                kind.endswith(("_call", "_call_output"))
                or kind.startswith("mcp_")
                or kind
                in (
                    "compaction",
                    "compaction_trigger",
                    "configuration_update",
                    "current_time_reminder",
                    "reasoning_deadline",
                    "program",
                    "program_output",
                    "tool_search_output",
                ),
                "Invalid Responses input item type",
            )


def validate_request(
    body: Any, anthropic: bool, *, betas: frozenset[str] = frozenset()
) -> None:
    require(isinstance(body, dict), "Request must be a JSON object")
    require(nonempty(body.get("model")), "model must be a nonempty string")
    require(type(body.get("stream", False)) is bool, "stream must be a boolean")
    tools = objects(body.get("tools", []), "tools")
    if anthropic:
        require("input" not in body, "Use messages with the Messages API")
        require(isinstance(body.get("tool_choice", {}), dict), "Invalid tool_choice")
        validate_messages(body, betas)
    else:
        require("messages" not in body, "Use input with Responses")
        validate_responses(body)
    names = set()
    for tool in tools:
        kind = tool.get("type", "custom" if anthropic else None)
        require(nonempty(kind), "Missing tool type")
        if kind in ("function", "custom"):
            name = tool.get("name")
            require(
                nonempty(name) and name not in names, "Invalid or duplicate tool name"
            )
            names.add(name)
            if anthropic:
                require(
                    re.fullmatch(r"[a-zA-Z0-9_-]{1,128}", name),
                    "Invalid Messages tool name",
                )
                schema = tool.get("input_schema")
                require(
                    kind == "custom"
                    and isinstance(schema, dict)
                    and schema.get("type") == "object",
                    "Expected tool input_schema with type object",
                )
            elif tool.get("parameters") is not None:
                require(isinstance(tool["parameters"], dict), "Invalid tool parameters")
    choice = body.get("tool_choice")
    if "tool_choice" not in body or (not anthropic and choice is None):
        return
    if anthropic:
        require(
            isinstance(choice, dict)
            and choice.get("type") in ("auto", "any", "tool", "none"),
            "Invalid tool_choice",
        )
        if "disable_parallel_tool_use" in choice:
            require(
                type(choice["disable_parallel_tool_use"]) is bool,
                "Invalid disable_parallel_tool_use",
            )
    else:
        require(
            choice in ("auto", "none", "required") or isinstance(choice, dict),
            "Invalid tool_choice",
        )
    if isinstance(choice, dict):
        require(nonempty(choice.get("type")), "Missing tool_choice.type")
        if choice["type"] in ("tool", "function", "custom"):
            require(
                nonempty(choice.get("name")) and choice["name"] in names,
                "tool_choice must name a declared tool",
            )
    if choice == "required" or (anthropic and choice["type"] == "any"):
        require(tools, "tool_choice requires tools")
