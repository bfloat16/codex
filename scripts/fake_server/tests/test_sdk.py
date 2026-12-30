"""Optional strict checks with the official Python clients, using only loopback."""

import unittest
from importlib.util import find_spec

from scripts.fake_server.tests.support import running_server


class SdkTests(unittest.TestCase):
    @unittest.skipUnless(find_spec("anthropic"), "install anthropic to check Messages")
    def test_messages(self):
        from anthropic import Anthropic

        with (
            running_server() as server,
            Anthropic(
                base_url=f"http://127.0.0.1:{server.server_port}",
                api_key="fake",
                max_retries=0,
                timeout=10,
                _strict_response_validation=True,
            ) as client,
        ):
            for prompt, expected in (("echo hello", "text"), ("reasoning", "tool_use")):
                args = dict(
                    model="claude-sonnet-4-6",
                    messages=[{"role": "user", "content": prompt}],
                    max_tokens=8192,
                    thinking={"type": "adaptive"},
                    output_config={"effort": "medium"},
                    tools=[
                        {"name": "exec_command", "input_schema": {"type": "object"}}
                    ],
                )
                count = client.messages.count_tokens(
                    model=args["model"], messages=args["messages"]
                )
                self.assertGreater(count.input_tokens, 0)
                with client.messages.stream(**args) as stream:
                    streamed = stream.get_final_message()
                for result in (streamed, client.messages.create(**args)):
                    self.assertEqual(result.content[-1].type, expected)
                    self.assertGreater(result.usage.output_tokens, 0)

    @unittest.skipUnless(find_spec("openai"), "install openai to check Responses")
    def test_responses(self):
        from openai import OpenAI

        with (
            running_server() as server,
            OpenAI(
                base_url=f"http://127.0.0.1:{server.server_port}/v1",
                api_key="fake",
                max_retries=0,
                timeout=10,
                _strict_response_validation=True,
            ) as client,
        ):
            for prompt, expected in (
                ("echo hello", "message"),
                ("reasoning", "function_call"),
            ):
                args = dict(
                    model="gpt-5",
                    input=prompt,
                    reasoning={"effort": "medium", "summary": "auto"},
                    tools=[
                        {
                            "type": "function",
                            "name": "exec_command",
                            "parameters": {"type": "object"},
                        }
                    ],
                )
                count = client.responses.input_tokens.count(
                    model=args["model"], input=prompt
                )
                self.assertGreater(count.input_tokens, 0)
                with client.responses.stream(**args) as stream:
                    streamed = stream.get_final_response()
                for result in (streamed, client.responses.create(**args)):
                    self.assertEqual(result.output[-1].type, expected)
                    self.assertGreater(result.usage.total_tokens, 0)
