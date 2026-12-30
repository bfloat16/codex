import json
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.fake_server.config import render_codex_config
from scripts.fake_server.tests.support import (
    find_codex_binary,
    run_codex,
    running_server,
)


class McpRoundTrip(unittest.TestCase):
    def test_direct_and_discovered_tools(self):
        with running_server() as server:
            self.check_protocols(server)

    def check_protocols(self, server):
        auditor = server.auditor
        binary = find_codex_binary(None)
        for style in ("anthropic_style", "openai_style"):
            for search in (False, True):
                with (
                    self.subTest(style=style, search=search),
                    tempfile.TemporaryDirectory() as tmp,
                ):
                    auditor.reset()
                    home = Path(tmp) / "home"
                    work = Path(tmp) / "work"
                    home.mkdir()
                    work.mkdir()
                    model = "fake-oss-probe"
                    catalog = {
                        model: {"open_source": True, "supports_search_tool": search}
                    }
                    (home / "models_modified.json").write_text(
                        json.dumps(catalog), encoding="utf-8"
                    )
                    cfg = render_codex_config(
                        *server.server_address, model, api_style=style
                    )
                    for label in ("a", "b"):
                        cfg += f"""\n[mcp_servers.fixture_{label}]
required = true
command = {json.dumps(sys.executable)}
args = {json.dumps([str(Path(__file__).with_name("mcp_probe.py").resolve()), label])}
"""
                    (home / "config.toml").write_text(cfg, encoding="utf-8")
                    proc = run_codex(
                        binary,
                        home,
                        work,
                        ["exec", "--skip-git-repo-check", "mcp-test"],
                    )
                    self.assertIn("probe-ok-b", proc.stdout)
                    records = auditor.snapshot_records()
                    self.assertEqual(len(records), 3 if search else 2)
                    self.assertTrue(
                        all(record["audit"]["passed"] for record in records)
                    )
