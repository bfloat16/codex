import json
import os
import subprocess
import threading
import urllib.request
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

from scripts.fake_server.audit import ConversationAuditor
from scripts.fake_server.config import REPO_ROOT, ServerConfig
from scripts.fake_server.scenarios.engine import ScenarioEngine
from scripts.fake_server.server import FakeLlmHttpServer


def find_codex_binary(explicit: Path | None) -> Path:
    if explicit is not None:
        if not explicit.is_file():
            raise FileNotFoundError(f"codex binary not found: {explicit}")
        return explicit.resolve()
    exe = "codex.exe" if os.name == "nt" else "codex"
    for candidate in (
        REPO_ROOT / "target" / "debug" / exe,
        REPO_ROOT / "target" / "release" / exe,
    ):
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(
        "No compiled codex binary found under target/debug or target/release. "
        "Run `cargo build -p codex-cli --bin codex` first."
    )


def fetch_json(url: str, *, method: str = "GET") -> dict:
    req = urllib.request.Request(url, method=method)
    with urllib.request.urlopen(req, timeout=15) as resp:
        return json.loads(resp.read().decode("utf-8"))


def run_codex(
    codex_bin: Path,
    codex_home: Path,
    workdir: Path,
    args: list[str],
    *,
    expected_exit: int = 0,
) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    env["CODEX_HOME"] = str(codex_home)
    proc = subprocess.run(
        [str(codex_bin), *args],
        cwd=str(workdir),
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=120,
    )
    if proc.returncode != expected_exit:
        raise RuntimeError(
            f"codex {' '.join(args)} failed (exit={proc.returncode})\n"
            f"--- STDOUT ---\n{proc.stdout}\n"
            f"--- STDERR ---\n{proc.stderr}"
        )
    return proc


@contextmanager
def running_server() -> Iterator[FakeLlmHttpServer]:
    config = ServerConfig(port=0)
    auditor = ConversationAuditor()
    engine = ScenarioEngine(config, auditor)
    with FakeLlmHttpServer((config.host, 0), config, auditor, engine) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()
