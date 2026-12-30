import json
import time
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

from scripts.fake_server.audit import ConversationAuditor
from scripts.fake_server.common import estimate_request_input_tokens, make_id, utc_now
from scripts.fake_server.config import ServerConfig
from scripts.fake_server.messages import AnthropicSseWriter, parse_anthropic_request
from scripts.fake_server.reasoning import resolve_reasoning_mode
from scripts.fake_server.responses import SseWriter, openai_usage, parse_request
from scripts.fake_server.scenarios.engine import ScenarioEngine
from scripts.fake_server.structured import structured_output
from scripts.fake_server.validation import validate_request
from scripts.fake_server.writers import ClientDisconnectedError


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

    def handle_one_request(self) -> None:
        self.request_id = make_id("req")
        super().handle_one_request()

    def log_message(self, format: str, *args: Any) -> None:
        # Suppress default noisy BaseHTTPRequestHandler stderr logging.
        return

    def end_headers(self) -> None:
        if (
            getattr(self, "path", "")
            .split("?", 1)[0]
            .endswith(("/messages", "/messages/count_tokens"))
        ):
            self.send_header("request-id", self.request_id)
        else:
            self.send_header("x-request-id", self.request_id)
        super().end_headers()

    def _send_json(self, status: HTTPStatus, payload: Any) -> None:
        encoded = json.dumps(payload, ensure_ascii=False, indent=2).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(encoded)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(encoded)
        self.wfile.flush()

    def _bad_request(self, message: str) -> None:
        error = {"type": "invalid_request_error", "message": message}
        if self.path.split("?", 1)[0].endswith(("/messages", "/messages/count_tokens")):
            payload = {"type": "error", "error": error, "request_id": self.request_id}
        else:
            payload = {"error": {**error, "param": None, "code": None}}
        self._send_json(HTTPStatus.BAD_REQUEST, payload)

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
            "/v1/responses/input_tokens",
            "/responses/input_tokens",
            "/v1/messages/count_tokens",
            "/messages/count_tokens",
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

        is_anthropic = path.endswith(("/messages", "/messages/count_tokens"))
        try:
            content_length = int(self.headers.get("Content-Length", "0"))
            raw = self.rfile.read(content_length) if content_length > 0 else b""
            body = json.loads(raw.decode("utf-8"))
            if path.endswith(("/count_tokens", "/input_tokens")):
                if (
                    not isinstance(body, dict)
                    or not body.get("model")
                    or not body.get("messages" if is_anthropic else "input")
                ):
                    raise ValueError("Expected model and input for token counting")
                count = {"input_tokens": estimate_request_input_tokens(raw)}
                if not is_anthropic:
                    count["object"] = "response.input_tokens"
                self._send_json(HTTPStatus.OK, count)
                return
            betas = frozenset(
                beta.strip()
                for header in self.headers.get_all("anthropic-beta", [])
                for beta in header.split(",")
            )
            validate_request(body, is_anthropic, betas=betas)
            structured = structured_output(body)
        except (ValueError, RecursionError) as err:
            self._bad_request(str(err))
            return

        estimated_input_tokens = estimate_request_input_tokens(raw)
        if path.endswith("/compact"):
            self._send_json(
                HTTPStatus.OK,
                {
                    "id": make_id("cmp"),
                    "created_at": int(time.time()),
                    "object": "response.compaction",
                    "usage": openai_usage(estimated_input_tokens, 16),
                    "output": [
                        {
                            "type": "message",
                            "id": make_id("msg"),
                            "status": "completed",
                            "role": "assistant",
                            "content": [
                                {
                                    "type": "output_text",
                                    "annotations": [],
                                    "text": "[FakeServer Compacted Summary] Previous turns summarized.",
                                }
                            ],
                        }
                    ],
                },
            )
            return

        req_num = self.server.auditor.next_req_num()
        headers_lower = {k.lower(): v for k, v in self.headers.items()}
        api_style = "anthropic_style" if is_anthropic else "openai_style"
        reasoning_mode, reasoning_encrypted = resolve_reasoning_mode(
            path,
            api_style,
            body,
            self.server.fake_config.reasoning_mode,
        )
        parse = parse_anthropic_request if is_anthropic else parse_request
        parsed = parse(
            req_num,
            headers_lower,
            body,
            reasoning_mode=reasoning_mode,
            reasoning_encrypted=reasoning_encrypted,
            estimated_input_tokens=estimated_input_tokens,
        )
        sse = (
            AnthropicSseWriter(self, parsed)
            if is_anthropic
            else SseWriter(self, parsed)
        )

        if self.server.fake_config.verbose:
            print(
                f"  [verbose req=#{req_num}] model={parsed.model} subagent={parsed.subagent_tag} "
                f"items={parsed.item_counts} prompts={[p for _, p in parsed.user_turns]}",
                flush=True,
            )

        compact = is_anthropic and "compaction" in body
        try:
            if is_anthropic and body["max_tokens"] == 0 and not compact:
                sse.start()
                sse.send_completed()
                return
            if parsed.subagent_tag is not None and not compact:
                print(
                    f"[{utc_now()}] req=#{req_num} [SUBAGENT:{parsed.subagent_tag}] "
                    f"calls={len(parsed.current_turn_calls)}",
                    flush=True,
                )
                self.server.engine.handle_subagent(parsed, sse)
            else:
                audit = self.server.auditor.audit_request(parsed)
                if audit.reasoning_errors:
                    self._bad_request(audit.reasoning_errors[0])
                    return
                if compact:
                    sse.send_compaction()
                    return
                if structured is not None:
                    sse.start()
                    sse.send_assistant_text(structured)
                    sse.send_completed()
                    return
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
