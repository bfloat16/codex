"""Two-step Responses WebSocket fixture. Requires the optional websockets package."""

import argparse
import asyncio
import json
from typing import Any

from scripts.fake_server.config import DEFAULT_HOST
from scripts.fake_server.responses import SseWriter, parse_request


class WebSocketWriter(SseWriter):
    """Collect immutable snapshots of the same response events used by HTTP."""

    def __init__(self, body: dict[str, Any]) -> None:
        parsed = parse_request(1, {}, {**body, "stream": True})
        super().__init__(None, parsed)
        self.frames: list[str] = []

    def _start_stream(self) -> None:
        self.headers_sent = True

    def send_event(self, event_name: str, payload: dict[str, Any]) -> None:
        self.frames.append(json.dumps(payload, separators=(",", ":")))


async def handle_connection(websocket: Any) -> None:
    if websocket.request.path.split("?", 1)[0] != "/v1/responses":
        await websocket.close(code=1008, reason="expected /v1/responses")
        return
    waiting_for_output = False
    async for raw in websocket:
        body = json.loads(raw)
        if body.get("type") != "response.create":
            await websocket.close(code=1008, reason="expected response.create")
            return
        writer = WebSocketWriter(body)
        writer.start()
        if body.get("generate", True):
            if waiting_for_output:
                result = any(
                    item.get("type") == "function_call_output"
                    and item.get("call_id") == "exec-command-call"
                    for item in body.get("input", [])
                )
                writer.send_assistant_text(
                    "done" if result else "missing exec_command result"
                )
                waiting_for_output = False
            else:
                writer.send_function_call(
                    "exec-command-call", "exec_command", {"cmd": "echo websocket"}
                )
                waiting_for_output = any(
                    item["type"] == "function_call" for item in writer.output
                )
        writer.send_completed()
        for frame in writer.frames:
            await websocket.send(frame)


async def serve(port: int) -> None:
    from websockets.asyncio.server import serve as listen

    async with listen(handle_connection, DEFAULT_HOST, port) as server:
        port = server.sockets[0].getsockname()[1]
        print(
            f"""model_provider = "localapi_ws"
[model_providers.localapi_ws]
name = "localapi_ws"
base_url = "http://{DEFAULT_HOST}:{port}/v1"
wire_api = "responses"
supports_websockets = true""",
            flush=True,
        )
        await server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=8765)
    try:
        asyncio.run(serve(parser.parse_args().port))
    except KeyboardInterrupt:
        pass
