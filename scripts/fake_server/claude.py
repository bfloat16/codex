"""Messages model defaults and local server-side tool fixtures."""

ALWAYS_THINKING = frozenset(
    {
        "claude-fable-5",
        "claude-fable-5-1",
        "claude-fable-5-2",
        "claude-mythos-5",
        "claude-mythos-5-1",
        "claude-mythos-5-2",
        "claude-opus-5-5",
        "claude-opus-5-6",
        "claude-sonnet-5-5",
        "claude-sonnet-5-6",
    }
)
ADAPTIVE_DEFAULT = ALWAYS_THINKING | {
    "claude-opus-5",
    "claude-sonnet-5",
    "claude-haiku-5-5",
}
ADAPTIVE_ONLY = ADAPTIVE_DEFAULT | {"claude-opus-4-7", "claude-opus-4-8"}
NO_PREFILL = ADAPTIVE_ONLY | {
    "claude-opus-4-6",
    "claude-sonnet-4-6",
    "claude-mythos-preview",
}

COMPACT_BETA = "compact-2026-09-04"
WEB_SOURCE = {"url": "https://example.com/", "title": "Example Domain"}


def web_search_blocks(call_id: str) -> list[dict]:
    return [
        {
            "type": "server_tool_use",
            "id": call_id,
            "name": "web_search",
            "input": {"query": "web-test"},
        },
        {
            "type": "web_search_tool_result",
            "tool_use_id": call_id,
            "content": [
                {
                    "type": "web_search_result",
                    **WEB_SOURCE,
                    "encrypted_content": f"fake-search-{call_id}",
                }
            ],
        },
    ]


def web_test_enabled(body: dict, prompt: str) -> bool:
    return (
        prompt == "web-test"
        and body.get("tool_choice", {}).get("type") not in ("none", "tool")
        and any(
            tool.get("type") == "web_search_20250305"
            and tool.get("name") == "web_search"
            for tool in body.get("tools", [])
        )
    )
