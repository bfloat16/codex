"""Check request translation and terminal behavior through codex exec."""

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts.fake_server.config import render_codex_config
from scripts.fake_server.tests.support import (
    find_codex_binary,
    run_codex,
    running_server,
)


class CliTests(unittest.TestCase):
    def setUp(self):
        self.binary = find_codex_binary(None)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name) / "home"
        self.work = Path(tmp.name) / "work"
        self.home.mkdir()
        self.work.mkdir()

    def test_terminal_errors_are_not_retried(self):
        with running_server() as server:
            for style, prompt, error in [
                ("anthropic_style", "stream-refusal", "refusal"),
                ("anthropic_style", "stream-context-full", "context window"),
                ("anthropic_style", "stream-incomplete", "max_tokens"),
                ("openai_style", "stream-incomplete", "max_output_tokens"),
            ]:
                with self.subTest(style=style, prompt=prompt):
                    server.auditor.reset()
                    cfg = render_codex_config(
                        *server.server_address, "custom-model", api_style=style
                    )
                    (self.home / "config.toml").write_text(
                        cfg.replace("stream_max_retries = 0", "stream_max_retries = 1"),
                        encoding="utf-8",
                    )
                    proc = run_codex(
                        self.binary,
                        self.home,
                        self.work,
                        ["exec", "--json", "--skip-git-repo-check", prompt],
                        expected_exit=1,
                    )
                    self.assertIn(error, proc.stdout)
                    self.assertEqual(len(server.auditor.snapshot_records()), 1)

    def test_yield_delivers_one_report_in_the_same_turn(self):
        for style, tool, prompt in (
            ("anthropic_style", "exec_command", "bg-yield"),
            ("openai_style", "exec_command", "bg-yield"),
            ("openai_style", "agent", "bg-yield agent"),
        ):
            with (
                self.subTest(style=style, tool=tool),
                running_server() as server,
                patch.object(
                    server.engine, "handle_main", wraps=server.engine.handle_main
                ) as handle,
            ):
                cfg = render_codex_config(
                    *server.server_address, "custom-model", api_style=style
                )
                (self.home / "config.toml").write_text(cfg, encoding="utf-8")
                proc = run_codex(
                    self.binary,
                    self.home,
                    self.work,
                    [
                        "exec",
                        "--json",
                        "--skip-git-repo-check",
                        "--dangerously-bypass-approvals-and-sandbox",
                        prompt,
                    ],
                )
                self.assertIn("Background report received", proc.stdout)
                self.assertEqual(proc.stdout.count('"turn.started"'), 1)
                requests = [call.args[0] for call in handle.call_args_list]
                self.assertEqual([r.latest_prompt for r in requests], [prompt] * 3)
                self.assertEqual(
                    [
                        json.dumps(r.input_items).count("background_wait")
                        for r in requests
                    ],
                    [0, 1, 1],
                )
                last = requests[-1]
                self.assertEqual(
                    [c.name for c in last.current_turn_calls], [tool, "yield"]
                )
                self.assertIn(
                    "queued",
                    last.current_turn_outputs[last.current_turn_calls[-1].call_id],
                )
                (notice,) = last.current_turn_notifications
                self.assertIn("<status>completed</status>", notice)
                if tool == "agent":
                    self.assertIn("subagent-bg-ok", notice)
                else:
                    self.assertIn("<exit-code>0</exit-code>", notice)

    def test_long_context_and_output_schema(self):
        schema = self.work / "schema.json"
        schema.write_text(
            json.dumps(
                {
                    "type": "object",
                    "properties": {"ok": {"type": "boolean"}},
                    "required": ["ok"],
                    "additionalProperties": False,
                }
            ),
            encoding="utf-8",
        )
        with (
            running_server() as server,
            patch(
                "scripts.fake_server.server.estimate_request_input_tokens",
                return_value=500_000,
            ),
        ):
            for style in ("anthropic_style", "openai_style"):
                with self.subTest(style=style):
                    cfg = render_codex_config(
                        *server.server_address, "custom-model", api_style=style
                    )
                    (self.home / "config.toml").write_text(
                        "model_context_window = 1000000\n" + cfg, encoding="utf-8"
                    )
                    proc = run_codex(
                        self.binary,
                        self.home,
                        self.work,
                        [
                            "exec",
                            "--skip-git-repo-check",
                            "--output-schema",
                            str(schema),
                            "echo schema",
                        ],
                    )
                    self.assertEqual(json.loads(proc.stdout), {"ok": True})
                    rollout = max(
                        (self.home / "sessions").rglob("rollout-*.jsonl"),
                        key=lambda p: p.stat().st_mtime_ns,
                    )
                    payloads = [
                        json.loads(line)["payload"]
                        for line in rollout.read_text(encoding="utf-8").splitlines()
                    ]
                    windows = [
                        p["model_context_window"]
                        for p in payloads
                        if p.get("type") == "task_started"
                    ]
                    self.assertEqual(windows, [950_000])
                    self.assertTrue(
                        any(
                            p.get("usage", {}).get("input_tokens") == 500_000
                            for p in payloads
                        )
                    )
