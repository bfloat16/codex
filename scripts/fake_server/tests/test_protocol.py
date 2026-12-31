import json
import unittest
from contextlib import ExitStack
from http.client import HTTPConnection
from unittest.mock import patch

from scripts.fake_server.reasoning import (
    verify_anthropic_thinking_signature,
    verify_openai_reasoning,
)
from scripts.fake_server.tests.support import running_server


class ProtocolTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        stack = ExitStack()
        cls.addClassCleanup(stack.close)
        cls.server = stack.enter_context(running_server())

    def post(self, path, body, status=200, *, beta=None):
        conn = HTTPConnection(*self.server.server_address, timeout=5)
        self.addCleanup(conn.close)
        headers = {"Content-Type": "application/json"}
        if beta:
            headers["anthropic-beta"] = beta
        conn.request(
            "POST",
            "/v1/" + path,
            json.dumps(body),
            headers,
        )
        response = conn.getresponse()
        data = response.read().decode()
        self.assertEqual(response.status, status, data)
        messages = path.split("?")[0] == "messages"
        request_id = response.getheader("request-id" if messages else "x-request-id")
        self.assertTrue(request_id)
        if response.headers.get_content_type() == "application/json":
            result = json.loads(data)
            if messages and status == 400:
                self.assertEqual(result["request_id"], request_id)
            return result
        events = []
        for frame in data.strip().split("\n\n"):
            event, payload = frame.splitlines()
            events.append(json.loads(payload.removeprefix("data: ")))
            self.assertEqual(event, "event: " + events[-1]["type"])
        return events

    def test_compaction_and_signed_replay(self):
        beta = "context-1m-2025-08-07, compact-2026-09-04"
        body = {
            "model": "claude-opus-5-6",
            "max_tokens": 16000,
            "messages": [
                {"role": "user", "content": "echo before"},
                {"role": "assistant", "content": "done"},
            ],
            "compaction": {"type": "summarize"},
        }
        self.post("messages", body, 400)
        for change in (
            {"compaction": {"type": "invalid"}},
            {"context_management": {}},
            {"stop_sequences": ["stop"]},
            {"output_config": {"format": {"type": "json_schema", "schema": {}}}},
            {
                "tools": [{"name": "probe", "input_schema": {"type": "object"}}],
                "tool_choice": {"type": "any"},
            },
            {
                "messages": [
                    {
                        "role": "assistant",
                        "content": [
                            {
                                "type": "tool_use",
                                "name": "probe",
                                "id": "toolu_1",
                                "input": {},
                            }
                        ],
                    }
                ]
            },
        ):
            self.post("messages", {**body, **change}, 400, beta=beta)
        short = self.post("messages", {**body, "max_tokens": 1}, beta=beta)
        self.assertEqual((short["stop_reason"], short["content"]), ("max_tokens", []))
        result = self.post("messages?beta=true", body, beta=beta)
        self.assertEqual(result["stop_reason"], "compaction")
        (block,) = result["content"]
        self.assertEqual(block["type"], "compaction")
        self.assertTrue(block["content"] and block["signature"])
        usage = result["usage"]
        self.assertEqual((usage["input_tokens"], usage["output_tokens"]), (0, 0))
        self.assertGreater(usage["iterations"][0]["output_tokens"], 0)
        del body["compaction"]
        summary = {"role": "assistant", "content": [block]}
        prompt = {"role": "user", "content": "echo after"}
        body["messages"] = [summary, prompt]
        reply = self.post("messages", body, beta=beta)
        self.assertIn("echo after", reply["content"][-1]["text"])
        record = self.server.auditor.snapshot_records()[-1]
        self.assertEqual(
            record["item_counts"], {"compaction:assistant": 1, "text:user": 1}
        )
        self.assertTrue(record["audit"]["passed"])
        self.assertFalse(record["audit"]["rewind_detected"])
        second = self.post(
            "messages", {**body, "compaction": {"type": "summarize"}}, beta=beta
        )
        self.post(
            "messages",
            {
                **body,
                "messages": [
                    {"role": "assistant", "content": second["content"]},
                    {"role": "user", "content": "echo again"},
                ],
            },
            beta=beta,
        )
        self.assertFalse(
            self.server.auditor.snapshot_records()[-1]["audit"]["rewind_detected"]
        )
        text = {"type": "text", "text": "echo after"}
        for history in (
            [{"role": "user", "content": [block, text]}],
            [{"role": "assistant", "content": [block, text]}, prompt],
            [summary, {"role": "assistant", "content": "kept reply"}, prompt],
        ):
            reply = self.post("messages", {**body, "messages": history}, beta=beta)
            self.assertIn("echo after", reply["content"][-1]["text"])
        self.post("messages?beta=true", body, 400)
        for history in (
            [prompt, summary, prompt],
            [summary, summary, prompt],
            [{"role": "user", "content": [text, block]}],
            [{"role": "user", "content": [block, block, text]}],
            [prompt, {"role": "assistant", "content": "prefill"}],
        ):
            self.post("messages", {**body, "messages": history}, 400, beta=beta)
        for change in (
            {"signature": None},
            {"signature": "bad"},
            {"content": "changed"},
        ):
            summary["content"] = [{**block, **change}]
            self.post("messages", body, 400, beta=beta)

    def test_web_pause_and_cited_continuation(self):
        messages = [{"role": "user", "content": "web-test"}]
        body = {
            "model": "claude-sonnet-4-6",
            "max_tokens": 1024,
            "messages": messages,
            "tools": [{"type": "web_search_20250305", "name": "web_search"}],
        }
        events = self.post("messages", {**body, "stream": True})
        self.assertEqual(events[-2]["delta"]["stop_reason"], "pause_turn")
        self.assertEqual(
            events[-2]["usage"]["server_tool_use"]["web_search_requests"], 1
        )
        call, result = [
            e["content_block"] for e in events if e["type"] == "content_block_start"
        ]
        (args,) = [e["delta"] for e in events if e["type"] == "content_block_delta"]
        self.assertEqual(args["type"], "input_json_delta")
        call["input"] = json.loads(args["partial_json"])
        self.assertEqual(call["type"], "server_tool_use")
        self.assertEqual(result["type"], "web_search_tool_result")
        self.assertEqual(call["id"], result["tool_use_id"])
        messages.append({"role": "assistant", "content": [call, result]})
        events = self.post("messages", {**body, "stream": True})
        self.assertEqual(events[-2]["delta"]["stop_reason"], "end_turn")
        text, *citations = [
            e["delta"] for e in events if e["type"] == "content_block_delta"
        ]
        self.assertEqual(text, {"type": "text_delta", "text": "web-search-ok"})
        self.assertEqual(len(citations), 2)
        for citation in citations:
            self.assertEqual(citation["type"], "citations_delta")
            self.assertEqual(citation["citation"]["type"], "web_search_result_location")
            self.assertEqual(citation["citation"]["url"], result["content"][0]["url"])
        reply = self.post("messages", body)
        self.assertEqual(
            reply["content"],
            [
                {
                    "type": "text",
                    "text": text["text"],
                    "citations": [delta["citation"] for delta in citations],
                }
            ],
        )
        messages.extend(
            [
                {"role": "assistant", "content": reply["content"]},
                {"role": "user", "content": "echo web-test"},
            ]
        )
        followup = self.post("messages", body)
        self.assertIn("echo web-test", followup["content"][-1]["text"])
        for record in self.server.auditor.snapshot_records()[-3:]:
            self.assertTrue(record["audit"]["passed"])
            self.assertEqual(
                record["item_counts"]["web_search_tool_result:assistant"], 1
            )
        del messages[2:]
        self.post("messages", {**body, "tools": []}, 400)
        result["content"][0]["encrypted_content"] = "tampered"
        self.post("messages", body, 400)

    def test_structured_outputs(self):
        fmt = {
            "type": "json_schema",
            "schema": {
                "type": "object",
                "properties": {"n": {"type": "integer"}, "label": {"enum": ["ok"]}},
                "required": ["n", "label"],
                "additionalProperties": False,
            },
        }
        messages = self.post(
            "messages",
            {
                "model": "custom-oss",
                "messages": [{"role": "user", "content": "echo"}],
                "max_tokens": 1024,
                "output_config": {"format": fmt},
            },
        )
        response = self.post(
            "responses",
            {
                "model": "gpt-5",
                "input": "echo",
                "text": {"format": {**fmt, "name": "test"}},
            },
        )
        for content in (messages["content"], response["output"][0]["content"]):
            self.assertEqual(json.loads(content[0]["text"]), {"n": 0, "label": "ok"})

    def test_approval_requests_only_the_file_it_created(self):
        for prompt in ("approval", "approval slow"):
            with (
                self.subTest(prompt=prompt),
                patch("scripts.fake_server.scenarios.files.sleep") as delay,
            ):
                items = [{"type": "message", "role": "user", "content": prompt}]
                body = {
                    "model": "gpt-5",
                    "stream": True,
                    "input": items,
                    "tools": [{"type": "custom", "name": "apply_patch"}],
                }
                (create,) = self.post("responses", body)[-1]["response"]["output"]
                filename = (
                    create["input"].splitlines()[1].removeprefix("*** Add File: ")
                )
                self.assertRegex(filename, r"^fake_approval_[0-9a-f]{10}\.txt$")
                items.extend(
                    [
                        create,
                        {
                            "type": "custom_tool_call_output",
                            "call_id": create["call_id"],
                            "output": f"Success. Updated the following files:\nA {filename}\n",
                        },
                    ]
                )
                delete = self.post("responses", body)[-1]["response"]["output"][-1]
                self.assertEqual(
                    delete["input"],
                    f"*** Begin Patch\n*** Delete File: {filename}\n*** End Patch\n",
                )
                if prompt == "approval slow":
                    delay.assert_called_once_with(5)
                else:
                    delay.assert_not_called()
                items.extend(
                    [
                        delete,
                        {
                            "type": "custom_tool_call_output",
                            "call_id": delete["call_id"],
                            "output": "Deletion declined",
                        },
                    ]
                )
                (reply,) = self.post("responses", body)[-1]["response"]["output"]
                self.assertIn("Deletion declined", reply["content"][0]["text"])

    def test_failed_approval_setup_does_not_request_deletion(self):
        items = [{"type": "message", "role": "user", "content": "approval slow"}]
        body = {
            "model": "gpt-5",
            "stream": True,
            "input": items,
            "tools": [{"type": "custom", "name": "apply_patch"}],
        }
        (create,) = self.post("responses", body)[-1]["response"]["output"]
        items.extend(
            [
                create,
                {
                    "type": "custom_tool_call_output",
                    "call_id": create["call_id"],
                    "output": "Write failed",
                },
            ]
        )
        with patch("scripts.fake_server.scenarios.files.sleep") as delay:
            (reply,) = self.post("responses", body)[-1]["response"]["output"]
            delay.assert_not_called()
        self.assertIn("Write failed", reply["content"][0]["text"])

    def test_responses_stream(self):
        for prompt, tool, kind, key in (
            (
                "reasoning",
                {"type": "function", "name": "exec_command"},
                "function_call",
                "arguments",
            ),
            (
                "edit",
                {"type": "custom", "name": "apply_patch"},
                "custom_tool_call",
                "input",
            ),
        ):
            events = self.post(
                "responses",
                {"model": "gpt-5", "input": prompt, "stream": True, "tools": [tool]},
            )
            self.assertEqual(
                [e["sequence_number"] for e in events], list(range(len(events)))
            )
            final = events[-1]["response"]
            self.assertEqual(final["status"], "completed")
            self.assertEqual(
                final["output"],
                [e["item"] for e in events if e["type"] == "response.output_item.done"],
            )
            reasoning, call = final["output"]
            self.assertTrue(verify_openai_reasoning(reasoning["encrypted_content"])[0])
            self.assertEqual(call["type"], kind)
            changes = [
                e for e in events if e["type"].startswith(f"response.{kind}_{key}.")
            ]
            self.assertEqual([e["item_id"] for e in changes], [call["id"]] * 2)
            self.assertEqual([e["output_index"] for e in changes], [1, 1])
            self.assertEqual(changes[0]["delta"], changes[1][key])
            self.assertEqual(changes[1][key], call[key])

    def test_responses_text_and_limit(self):
        body = {
            "model": "gpt-5",
            "input": [{"role": "user", "content": "echo hello"}],
            "reasoning": {"effort": "none"},
        }
        result = self.post("responses", body)
        self.assertIn("echo hello", result["output"][0]["content"][0]["text"])
        events = self.post(
            "responses", {**body, "stream": True, "max_output_tokens": 16}
        )
        self.assertEqual(events[-1]["type"], "response.incomplete")
        result = events[-1]["response"]
        text = "".join(
            e["delta"] for e in events if e["type"] == "response.output_text.delta"
        )
        self.assertEqual(result["output"][0]["content"][0]["text"], text)
        self.assertEqual(result["output"][0]["status"], "incomplete")
        usage = result["usage"]
        self.assertEqual(usage["total_tokens"], usage["input_tokens"] + 16)
        self.assertEqual(usage["output_tokens_details"]["reasoning_tokens"], 0)

    def test_messages_thinking_and_tool_replay(self):
        messages = [{"role": "user", "content": "reasoning"}]
        body = {
            "model": "claude-sonnet-4-6",
            "messages": messages,
            "max_tokens": 4096,
            "thinking": {"type": "adaptive", "display": "omitted"},
            "tools": [{"name": "exec_command", "input_schema": {"type": "object"}}],
        }
        result = self.post("messages", body)
        self.assertEqual(result["stop_reason"], "tool_use")
        thinking, _, tool = result["content"]
        self.assertEqual(thinking["thinking"], "")
        self.assertTrue(verify_anthropic_thinking_signature("", thinking["signature"]))
        self.assertGreater(
            result["usage"]["output_tokens_details"]["thinking_tokens"], 0
        )
        messages.extend(
            [
                {"role": "assistant", "content": result["content"]},
                {
                    "role": "user",
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": tool["id"],
                            "content": "ok",
                        }
                    ],
                },
            ]
        )
        events = self.post("messages", {**body, "stream": True})
        self.assertEqual(events[-2]["delta"]["stop_reason"], "end_turn")
        self.assertEqual(events[-1]["type"], "message_stop")
        self.assertEqual(
            [e["index"] for e in events if e["type"] == "content_block_stop"], [0, 1]
        )
        thinking["thinking"] = "tampered"
        error = self.post("messages", body, 400)
        self.assertEqual(error["error"]["type"], "invalid_request_error")

    def test_messages_truncation(self):
        body = {
            "model": "claude-sonnet-4-6",
            "messages": [{"role": "user", "content": "echo hello"}],
            "max_tokens": 8,
            "stream": True,
            "thinking": {"type": "disabled"},
        }
        events = self.post("messages", body)
        self.assertEqual(
            [e["type"] for e in events],
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop",
            ],
        )
        self.assertEqual(events[1]["content_block"]["type"], "text")
        self.assertEqual(events[-2]["delta"]["stop_reason"], "max_tokens")
        self.assertEqual(events[-2]["usage"]["output_tokens"], 8)
        self.assertEqual(
            events[-2]["usage"]["output_tokens_details"], {"thinking_tokens": 0}
        )

    def test_invalid_requests(self):
        messages = {
            "model": "claude-sonnet-4-6",
            "messages": [{"role": "user", "content": "echo"}],
            "max_tokens": 1024,
        }
        for change in (
            {"messages": []},
            {"max_tokens": True},
            {"thinking": {"type": "enabled", "budget_tokens": 1024}},
            {"tools": [{"name": "lookup"}]},
            {"messages": [{"role": "system", "content": "oops"}]},
        ):
            error = self.post("messages", {**messages, **change}, 400)
            self.assertEqual(error["type"], "error")
            self.assertEqual(error["error"]["type"], "invalid_request_error")
        for change in (
            {"input": 42},
            {"input": [{"role": "user"}]},
            {"stream": 1},
            {"max_output_tokens": 15},
        ):
            error = self.post(
                "responses", {"model": "gpt-5", "input": "echo", **change}, 400
            )
            self.assertEqual(error["error"]["type"], "invalid_request_error")
