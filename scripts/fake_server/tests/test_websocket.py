"""Check the warm-up, tool and result frames without a network dependency."""

import json
import unittest
from types import SimpleNamespace
from unittest.mock import AsyncMock

from scripts.fake_server.websocket import handle_connection


class WebSocketTests(unittest.IsolatedAsyncioTestCase):
    async def test_warmup_and_tool_round_trip(self):
        ws = AsyncMock()
        ws.request = SimpleNamespace(path="/v1/responses")
        request = {
            "type": "response.create",
            "model": "test",
            "tools": [{"type": "function", "name": "exec_command"}],
        }
        ws.__aiter__.return_value = [
            json.dumps({**request, "generate": False}),
            json.dumps(request),
            json.dumps(
                {
                    **request,
                    "input": [
                        {
                            "type": "function_call_output",
                            "call_id": "exec-command-call",
                            "output": "websocket",
                        }
                    ],
                }
            ),
        ]
        await handle_connection(ws)
        events = [json.loads(call.args[0]) for call in ws.send.await_args_list]
        warmup, call, done = [
            ev["response"] for ev in events if ev["type"] == "response.completed"
        ]
        self.assertEqual(warmup["output"], [])
        self.assertEqual(call["output"][0]["name"], "exec_command")
        self.assertEqual(done["output"][0]["content"][0]["text"], "done")
