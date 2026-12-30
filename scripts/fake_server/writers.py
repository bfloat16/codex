import json
from http import HTTPStatus
from typing import Any

from scripts.fake_server.requests import ParsedRequest


class ClientDisconnectedError(Exception):
    """Raised when the client closes the HTTP stream mid-response (e.g. Esc interrupt)."""


class ResponseWriter:
    def __init__(self, handler, parsed: ParsedRequest) -> None:
        self._handler = handler
        self.body = parsed.raw_body
        self.stream = self.body.get("stream", False)
        self.encrypted = parsed.reasoning_encrypted
        self.input_tokens = parsed.estimated_input_tokens
        self.reasoning_tokens = 0
        self.visible_tokens = 0
        self.limit = self.body.get("max_tokens", self.body.get("max_output_tokens"))
        self.truncated = False
        self.headers_sent = False
        self.output: list[dict] = []
        choice = self.body.get("tool_choice")
        policy = choice.get("type") if isinstance(choice, dict) else choice
        self.tools = [] if policy == "none" else parsed.tools.tool_names
        if policy in ("tool", "function", "custom"):
            self.tools = [choice["name"]]

    def _start_stream(self) -> None:
        if not self.stream:
            return
        self._handler.send_response(HTTPStatus.OK)
        self._handler.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self._handler.send_header("Cache-Control", "no-cache")
        self._handler.send_header("Connection", "close")
        self._handler.end_headers()
        self.headers_sent = True

    def send_event(self, event_name: str, payload: dict[str, Any]) -> None:
        if not self.stream:
            return
        data = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
        try:
            self._handler.wfile.write(f"event: {event_name}\ndata: {data}\n\n".encode())
            self._handler.wfile.flush()
        except OSError as err:
            raise ClientDisconnectedError(str(err)) from err

    @property
    def output_tokens(self) -> int:
        total = self.reasoning_tokens + self.visible_tokens
        return total if self.limit is None else min(total, self.limit)

    def _limit_chunks(self, chunks: list[str]) -> list[str]:
        size = sum(map(len, chunks))
        if (
            self.limit is not None
            and size > (remaining := self.limit - self.output_tokens) * 4
        ):
            self.truncated = True
            chunks = ["".join(chunks)[: remaining * 4]]
            size = remaining * 4
        self.visible_tokens += (size + 3) // 4
        return chunks

    def _can_call(self, name: str, payload: str) -> bool:
        if name not in self.tools:
            self.send_assistant_text(f"[FakeServer] Tool `{name}` is unavailable.")
            return False
        self.visible_tokens += (len(payload) + 3) // 4
        if (
            self.limit is not None
            and self.visible_tokens + self.reasoning_tokens > self.limit
        ):
            self.truncated = True
            return False
        return True

    def send_assistant_text(
        self, text: str, *, chunk_size: int = 80, delay_s: float = 0.01
    ) -> str:
        chunks = [
            text[i : i + chunk_size] for i in range(0, len(text), chunk_size)
        ] or [""]
        return self.stream_assistant_chunks(chunks, delay_s=delay_s, finish_item=True)
