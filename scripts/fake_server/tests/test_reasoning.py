import argparse
import copy
import json
import tempfile
import unittest
from pathlib import Path

from scripts.fake_server.config import REPO_ROOT, render_codex_config
from scripts.fake_server.reasoning import (
    ANTHROPIC_REDACTED_PREFIX,
    ANTHROPIC_SIGNATURE_PREFIX,
    verify_openai_reasoning,
)
from scripts.fake_server.tests.support import (
    fetch_json,
    find_codex_binary,
    run_codex,
    running_server,
)


def build_test_models_catalog(repo_models_path: Path) -> dict:
    catalog = json.loads(repo_models_path.read_text(encoding="utf-8"))
    models = catalog["models"]
    template = copy.deepcopy(models[0])

    def make_model(
        slug: str,
        *,
        open_source: bool,
        use_responses_lite: bool,
        context_window: int,
    ) -> dict:
        entry = copy.deepcopy(template)
        entry["slug"] = slug
        entry["display_name"] = slug
        entry["open_source"] = open_source
        entry["use_responses_lite"] = use_responses_lite
        entry["context_window"] = context_window
        entry["max_context_window"] = context_window
        entry["auto_compact_token_limit"] = None
        entry["supports_reasoning_summaries"] = True
        entry["default_reasoning_level"] = "medium"
        entry["supported_reasoning_levels"] = [
            {"effort": "low", "description": "low"},
            {"effort": "medium", "description": "medium"},
            {"effort": "high", "description": "high"},
        ]
        return entry

    catalog["models"] = [
        make_model(
            "fake-closed-openai",
            open_source=False,
            use_responses_lite=True,
            context_window=272_000,
        ),
        make_model(
            "fake-oss-openai",
            open_source=True,
            use_responses_lite=False,
            context_window=272_000,
        ),
        make_model(
            "fake-claude-anthropic",
            open_source=False,
            use_responses_lite=False,
            context_window=200_000,
        ),
        make_model(
            "fake-oss-anthropic",
            open_source=True,
            use_responses_lite=False,
            context_window=200_000,
        ),
    ]
    return catalog


def load_rollout_reasoning_and_usage(
    codex_home: Path,
) -> tuple[list[dict], list[dict]]:
    rollouts = sorted((codex_home / "sessions").rglob("rollout-*.jsonl"))
    if not rollouts:
        raise AssertionError(f"No rollout JSONL found under {codex_home / 'sessions'}")
    rollout = rollouts[-1]
    reasoning_items: list[dict] = []
    usage_records: list[dict] = []
    for line in rollout.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        entry = json.loads(line)
        etype = entry.get("type")
        payload = entry.get("payload")
        if etype == "response_item" and isinstance(payload, dict):
            if payload.get("type") == "reasoning":
                reasoning_items.append(payload)
        elif etype == "token_usage_record" and isinstance(payload, dict):
            usage_records.append(payload)
    return reasoning_items, usage_records


def verify_mode(
    codex_bin: Path,
    port: int,
    catalog: dict,
    *,
    mode_name: str,
    api_style: str,
    model: str,
    expected_include_encrypted: bool | None,
    min_step2_verified: int,
    min_resume_verified: int,
    expect_redacted_on_resume: bool,
) -> None:
    fetch_json(f"http://127.0.0.1:{port}/_fake/reset", method="POST")

    with tempfile.TemporaryDirectory(prefix=f"codex-e2e-{mode_name}-") as tmp:
        tmp_path = Path(tmp)
        codex_home = tmp_path / "codex_home"
        workdir = tmp_path / "work"
        codex_home.mkdir()
        workdir.mkdir()

        (codex_home / "models.json").write_text(
            json.dumps(catalog, indent=2), encoding="utf-8", newline="\n"
        )
        cfg = render_codex_config(
            "127.0.0.1",
            port,
            model,
            api_style=api_style,
            reasoning_mode="auto",
        )
        (codex_home / "config.toml").write_text(cfg, encoding="utf-8", newline="\n")

        # Turn 1: two-step tool call turn with reasoning emission + in-turn replay.
        run_codex(
            codex_bin,
            codex_home,
            workdir,
            [
                "exec",
                "--dangerously-bypass-approvals-and-sandbox",
                "--skip-git-repo-check",
                "reasoning",
            ],
        )

        # Verify Rollout JSONL persistence BEFORE resume.
        reasoning_items, usage_records = load_rollout_reasoning_and_usage(codex_home)
        assert len(reasoning_items) >= 2, (
            f"[{mode_name}] expected >=2 persisted reasoning items after Turn 1, got {len(reasoning_items)}: {reasoning_items}"
        )
        assert len(usage_records) >= 2, (
            f"[{mode_name}] expected >=2 token_usage_record entries, got {len(usage_records)}"
        )
        for rec in usage_records:
            u = rec["usage"]
            assert u["input_tokens"] > 0, f"[{mode_name}] input_tokens must be > 0: {u}"
            assert 0 < u["reasoning_output_tokens"] <= u["output_tokens"], u
            assert u["output_tokens"] > 0, (
                f"[{mode_name}] output_tokens must be > 0: {u}"
            )
            assert u["total_tokens"] == u["input_tokens"] + u["output_tokens"], (
                f"[{mode_name}] total_tokens mismatch: {u}"
            )

        if mode_name == "openai_encrypted":
            for item in reasoning_items:
                enc = item.get("encrypted_content")
                ok, _ = verify_openai_reasoning(enc or "")
                assert ok, f"[{mode_name}] invalid persisted encrypted_content: {item}"
        elif mode_name == "openai_unencrypted":
            types_seen = {
                part.get("type")
                for item in reasoning_items
                for part in (item.get("content") or [])
            }
            assert "reasoning_text" in types_seen and "text" in types_seen, (
                f"[{mode_name}] expected both reasoning_text and text persisted, got {types_seen}: {reasoning_items}"
            )
            for item in reasoning_items:
                assert not item.get("encrypted_content"), (
                    f"[{mode_name}] expected no encrypted_content: {item}"
                )
        elif mode_name == "anthropic_encrypted":
            has_signed = any(
                item.get("content")
                and isinstance(item.get("encrypted_content"), str)
                and item["encrypted_content"].startswith(ANTHROPIC_SIGNATURE_PREFIX)
                for item in reasoning_items
            )
            has_redacted = any(
                item.get("content") is None
                and isinstance(item.get("encrypted_content"), str)
                and item["encrypted_content"].startswith(ANTHROPIC_REDACTED_PREFIX)
                for item in reasoning_items
            )
            assert has_signed and has_redacted, (
                f"[{mode_name}] expected signed + redacted thinking in rollout: {reasoning_items}"
            )
        elif mode_name == "anthropic_unencrypted":
            for item in reasoning_items:
                assert not item.get("encrypted_content"), (
                    f"[{mode_name}] expected no signature: {item}"
                )
                assert item.get("content"), (
                    f"[{mode_name}] expected plaintext content: {item}"
                )

        # Turn 2: Cold resume from disk JSONL! Must replay Turn 1's reasoning items back to server.
        run_codex(
            codex_bin,
            codex_home,
            workdir,
            [
                "exec",
                "resume",
                "--last",
                "--dangerously-bypass-approvals-and-sandbox",
                "--skip-git-repo-check",
                "echo after-resume",
            ],
        )

        audit = fetch_json(f"http://127.0.0.1:{port}/_fake/audit")
        records = audit["records"]
        assert audit["all_passed"], (
            f"[{mode_name}] server audit failed: {json.dumps(records, indent=2)}"
        )
        assert len(records) == 3, (
            f"[{mode_name}] expected 3 requests (turn1-step1, turn1-step2, turn2-resume), got {len(records)}"
        )

        for rec in records:
            assert rec["reasoning_mode"] == mode_name, (
                f"[{mode_name}] wrong detected reasoning_mode: {rec['reasoning_mode']}"
            )
            if expected_include_encrypted is not None:
                has_inc = "reasoning.encrypted_content" in rec["include"]
                assert has_inc == expected_include_encrypted, (
                    f"[{mode_name}] include={rec['include']} expected encrypted={expected_include_encrypted}"
                )

        step2_audit = records[1]["audit"]
        assert step2_audit["reasoning_verified_count"] >= min_step2_verified, (
            f"[{mode_name}] step 2 verified reasoning count too low: {step2_audit}"
        )

        resume_audit = records[2]["audit"]
        assert resume_audit["reasoning_verified_count"] >= min_resume_verified, (
            f"[{mode_name}] resume verified reasoning count too low: {resume_audit}"
        )
        if expect_redacted_on_resume:
            assert resume_audit["reasoning_redacted_count"] >= 1, (
                f"[{mode_name}] expected redacted_thinking replayed on resume: {resume_audit}"
            )

        print(
            f"[PASS] {mode_name:22s} | reqs={len(records)} | "
            f"step2_verified={step2_audit['reasoning_verified_count']} | "
            f"resume_verified={resume_audit['reasoning_verified_count']} "
            f"(redacted={resume_audit['reasoning_redacted_count']}) | "
            f"rollout_reasoning={len(reasoning_items)} | usage_records={len(usage_records)}",
            flush=True,
        )


def run_modes(codex_bin: Path) -> None:
    catalog = build_test_models_catalog(
        REPO_ROOT / "crates" / "models-manager" / "models.json"
    )

    with running_server() as server:
        port = server.server_address[1]
        modes = [
            dict(
                mode_name="openai_encrypted",
                api_style="openai_style",
                model="fake-closed-openai",
                expected_include_encrypted=True,
                min_step2_verified=1,
                min_resume_verified=2,
                expect_redacted_on_resume=False,
            ),
            dict(
                mode_name="openai_unencrypted",
                api_style="openai_style",
                model="fake-oss-openai",
                expected_include_encrypted=False,
                min_step2_verified=1,
                min_resume_verified=2,
                expect_redacted_on_resume=False,
            ),
            dict(
                mode_name="anthropic_encrypted",
                api_style="anthropic_style",
                model="fake-claude-anthropic",
                expected_include_encrypted=None,
                min_step2_verified=2,  # signed thinking + redacted_thinking
                min_resume_verified=3,  # + empty-text signed thinking from step 2
                expect_redacted_on_resume=True,
            ),
            dict(
                mode_name="anthropic_unencrypted",
                api_style="anthropic_style",
                model="fake-oss-anthropic",
                expected_include_encrypted=None,
                min_step2_verified=1,  # unsigned thinking replayed!
                min_resume_verified=2,  # both unsigned thinkings replayed after resume!
                expect_redacted_on_resume=False,
            ),
        ]
        for spec in modes:
            verify_mode(codex_bin, port, catalog, **spec)

    print("\nALL 4 REASONING MODES PASSED END-TO-END!", flush=True)


class ReasoningTests(unittest.TestCase):
    def test_reasoning_and_cold_resume(self):
        run_modes(find_codex_binary(None))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(
        description="Run reasoning and cold resume checks."
    )
    parser.add_argument("--codex-bin", type=Path)
    run_modes(find_codex_binary(parser.parse_args().codex_bin))
