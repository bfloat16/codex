"""Inspect actual Messages requests emitted by codex exec over loopback."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts.fake_server.config import REPO_ROOT, render_codex_config
from scripts.fake_server.messages import parse_anthropic_request
from scripts.fake_server.tests.support import (
    find_codex_binary,
    run_codex,
    running_server,
)


class MessagesIntegrationTests(unittest.TestCase):
    def setUp(self):
        self.binary = find_codex_binary(None)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name) / "home"
        self.work = Path(tmp.name) / "work"
        self.home.mkdir()
        self.work.mkdir()
        capture = patch(
            "scripts.fake_server.server.parse_anthropic_request",
            wraps=parse_anthropic_request,
        )
        self.requests = capture.start()
        self.addCleanup(capture.stop)

    def run_prompt(
        self, server, model, prompt, *, config="", provider="", resume=False
    ):
        cfg = render_codex_config(
            *server.server_address, model, api_style="anthropic_style"
        )
        (self.home / "config.toml").write_text(
            f"{config}\n{cfg}\n{provider}\n", encoding="utf-8"
        )
        args = ["exec"]
        if resume:
            args.extend(["resume", "--last"])
        args.extend(["--skip-git-repo-check", prompt])
        return run_codex(self.binary, self.home, self.work, args).stdout

    def test_long_context_uses_merged_maximum_and_preserves_beta_flags(self):
        beta = "context-1m-2025-08-07"
        template = json.loads(
            (REPO_ROOT / "crates/models-manager/models.json").read_text(
                encoding="utf-8"
            )
        )["models"][0]
        model = "custom-oss"
        template.update(
            slug=model,
            open_source=True,
            max_context_window=1_000_000,
            use_responses_lite=False,
        )
        (self.home / "models.json").write_text(
            json.dumps({"models": [template]}), encoding="utf-8"
        )
        with running_server() as server:
            self.run_prompt(server, model, "echo base catalog")
            self.assertEqual(self.requests.call_args.args[1]["anthropic-beta"], beta)
            for model, maximum, extra, expected in [
                ("custom-oss", 200_000, "other-beta", ["other-beta"]),
                ("custom-oss", 1_000_000, "other-beta", ["other-beta", beta]),
                ("custom-oss", 1_048_576, f"other-beta, {beta}", ["other-beta", beta]),
                ("custom-oss-1M", 999_999, "other-beta", ["other-beta"]),
                ("claude-opus-4-7", 200_000, "other-beta", ["other-beta"]),
            ]:
                with self.subTest(model=model, maximum=maximum):
                    overlay = {
                        model: {"max_context_window": maximum, "open_source": True}
                    }
                    (self.home / "models_modified.json").write_text(
                        json.dumps(overlay), encoding="utf-8"
                    )
                    self.run_prompt(
                        server,
                        model,
                        "echo headers",
                        config="model_context_window = 128000",
                        provider=f'http_headers = {{ "anthropic-beta" = "{extra}" }}',
                    )
                    _, headers, body = self.requests.call_args.args
                    self.assertEqual(body["model"], model)
                    self.assertEqual(
                        [flag.strip() for flag in headers["anthropic-beta"].split(",")],
                        expected,
                    )

    def test_cached_search_does_not_declare_the_live_tool(self):
        with running_server() as server:
            self.run_prompt(
                server, "custom-model", "echo cached", config='web_search = "cached"'
            )
            body = self.requests.call_args.args[2]
            self.assertFalse(any(t["name"] == "web_search" for t in body["tools"]))

    def test_live_search_resumes_and_preserves_citations(self):
        with running_server() as server:
            config = 'web_search = "live"'
            model = "claude-sonnet-4-6"
            reply = self.run_prompt(server, model, "web-test", config=config)
            self.assertIn("web-search-ok", reply)
            self.assertEqual(reply.count("https://example.com/"), 1)
            self.assertEqual(self.requests.call_count, 2)
            self.run_prompt(
                server, model, "echo after search", config=config, resume=True
            )
            body = self.requests.call_args.args[2]
            blocks = [
                b
                for m in body["messages"]
                if m["role"] == "assistant"
                for b in m["content"]
            ]
            self.assertEqual(
                [b["type"] for b in blocks],
                ["server_tool_use", "web_search_tool_result", "text"],
            )
            self.assertEqual(blocks[-1]["text"], "web-search-ok")
            self.assertEqual(
                [citation["encrypted_index"] for citation in blocks[-1]["citations"]],
                ["fake-search-index", "fake-search-index-2"],
            )

    def test_remote_compaction_sends_the_signed_summary_first(self):
        model = "custom-model"
        cfg = "model_context_window = 1000000\nmodel_auto_compact_token_limit = 50000"
        with (
            running_server() as server,
            patch(
                "scripts.fake_server.server.estimate_request_input_tokens",
                side_effect=[60000, 60000, 400, 500],
            ),
        ):
            self.run_prompt(
                server, model, "reasoning", config=cfg, provider='compact = "remotev1"'
            )
            requests = self.requests.call_args_list
            self.assertEqual(len(requests), 3)
            self.assertEqual(requests[1].args[2]["compaction"], {"type": "summarize"})
            self.run_prompt(
                server,
                model,
                "echo after summary",
                config=cfg,
                provider='compact = "remotev1"',
                resume=True,
            )
            for request in requests[1:]:
                _, headers, body = request.args
                self.assertEqual(
                    set(headers["anthropic-beta"].split(",")),
                    {"compact-2026-09-04", "context-1m-2025-08-07"},
                )
            for request in requests[2:]:
                block = request.args[2]["messages"][0]["content"][0]
                self.assertEqual(block["type"], "compaction")
                self.assertTrue(block["signature"])
