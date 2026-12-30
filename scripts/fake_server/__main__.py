import argparse
import sys
from pathlib import Path

from scripts.fake_server.audit import ConversationAuditor
from scripts.fake_server.config import (
    DEFAULT_HOST,
    DEFAULT_MODEL,
    DEFAULT_PORT,
    REPO_ROOT,
    ServerConfig,
    render_codex_config,
)
from scripts.fake_server.scenarios.engine import ScenarioEngine
from scripts.fake_server.server import FakeLlmHttpServer


def build_arg_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="python -m scripts.fake_server",
        description=(
            "Fake dual-protocol LLM server (OpenAI Responses API + Anthropic Messages API)\n"
            "for end-to-end testing of Codex CLI (long-running commands, subagents, interrupts, rewind,\n"
            "and encrypted/unencrypted reasoning across OpenAI & Anthropic protocols)."
        ),
        formatter_class=argparse.RawTextHelpFormatter,
    )
    parser.add_argument(
        "--host", default=DEFAULT_HOST, help=f"Bind host (default: {DEFAULT_HOST})"
    )
    parser.add_argument(
        "--port",
        type=int,
        default=DEFAULT_PORT,
        help=f"Bind port (default: {DEFAULT_PORT}; 0 for random free port)",
    )
    parser.add_argument(
        "--model",
        default=DEFAULT_MODEL,
        help=f"Model slug written to generated config.toml (default: {DEFAULT_MODEL})",
    )
    parser.add_argument(
        "--style",
        choices=("openai", "anthropic"),
        default="openai",
        help="API style written to config.toml when using --write-config (server always serves BOTH).",
    )
    parser.add_argument(
        "--reasoning-mode",
        choices=("auto", "encrypted", "unencrypted"),
        default="auto",
        help=(
            "Reasoning wire format mode (default: auto).\n"
            "  auto:        OpenAI defaults to encrypted unless OSS without explicit include;\n"
            "               Anthropic checks model slug for open-source hints.\n"
            "  encrypted:   OpenAI encrypted_content / Anthropic signed thinking + redacted_thinking.\n"
            "  unencrypted: OpenAI plaintext reasoning / Anthropic unsigned thinking."
        ),
    )
    parser.add_argument(
        "--write-config",
        type=Path,
        default=None,
        help="Write a ready-to-use isolated CODEX_HOME config.toml into this directory.",
    )
    parser.add_argument(
        "--chunk-delay",
        type=float,
        default=0.35,
        help="Per-chunk delay in seconds for the `slow` scenario (default: 0.35).",
    )
    parser.add_argument(
        "--bg-sleep",
        type=int,
        default=14,
        help="Command runtime in seconds for `bg-timeout` (default: 14, yield_time_ms=10000).",
    )
    parser.add_argument(
        "--log-file",
        type=Path,
        default=None,
        help="Optional JSONL path to append every incoming request & audit report.",
    )
    parser.add_argument(
        "--verbose",
        action="store_true",
        help="Print detailed item counts and prompt history for every incoming request.",
    )
    return parser


def main() -> int:
    args = build_arg_parser().parse_args()
    config = ServerConfig(
        host=args.host,
        port=args.port,
        model=args.model,
        reasoning_mode=args.reasoning_mode,
        chunk_delay=args.chunk_delay,
        bg_sleep_seconds=args.bg_sleep,
        verbose=args.verbose,
    )
    auditor = ConversationAuditor(log_file=args.log_file)
    engine = ScenarioEngine(config, auditor)

    try:
        server = FakeLlmHttpServer((config.host, config.port), config, auditor, engine)
    except OSError as err:
        sys.stderr.write(
            f"[fake-llm] failed to bind http://{config.host}:{config.port}: {err}\n"
        )
        return 2

    bound_port = server.server_address[1]
    selected_style = "anthropic_style" if args.style == "anthropic" else "openai_style"
    config_toml = render_codex_config(
        config.host,
        bound_port,
        config.model,
        api_style=selected_style,
        reasoning_mode=config.reasoning_mode,
    )
    alt_style = (
        "openai_style" if selected_style == "anthropic_style" else "anthropic_style"
    )
    alt_config_toml = render_codex_config(
        config.host,
        bound_port,
        config.model,
        api_style=alt_style,
        reasoning_mode=config.reasoning_mode,
    )

    if args.write_config is not None:
        args.write_config.mkdir(parents=True, exist_ok=True)
        cfg_path = args.write_config / "config.toml"
        cfg_path.write_text(config_toml, encoding="utf-8", newline="\n")
        print(
            f"[fake-llm] wrote isolated Codex config ({selected_style}) to: {cfg_path}",
            flush=True,
        )
        repo_models = REPO_ROOT / "crates" / "models-manager" / "models.json"
        if repo_models.is_file():
            dst_models = args.write_config / "models.json"
            if not dst_models.exists():
                dst_models.write_text(
                    repo_models.read_text(encoding="utf-8"),
                    encoding="utf-8",
                    newline="\n",
                )
                print(
                    f"[fake-llm] copied reference catalog to: {dst_models}", flush=True
                )

    print(
        f"[fake-llm] OpenAI Responses API:   http://{config.host}:{bound_port}/v1/responses",
        flush=True,
    )
    print(
        f"[fake-llm] Anthropic Messages API: http://{config.host}:{bound_port}/v1/messages",
        flush=True,
    )
    print(
        f"[fake-llm] Audit API:              http://{config.host}:{bound_port}/_fake/audit",
        flush=True,
    )
    print(f"\n--- config.toml ({selected_style}) ---", flush=True)
    print(config_toml, end="", flush=True)
    print(f"\n--- config.toml ({alt_style}) ---", flush=True)
    print(alt_config_toml, end="", flush=True)
    print("--------------------------------------", flush=True)
    if args.write_config is not None:
        resolved = args.write_config.resolve()
        print("\nLaunch Codex CLI (PowerShell):", flush=True)
        print(
            f'  $env:CODEX_HOME="{resolved}"; .\\target\\release\\codex.exe', flush=True
        )
        print("Launch Codex CLI (bash/zsh):", flush=True)
        print(f'  CODEX_HOME="{resolved}" ./target/release/codex', flush=True)
    print(
        "\nSend `help` in Codex for the full scenario list, or send any prompt to step through the fixed flow.\n",
        flush=True,
    )

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        print("\n[fake-llm] shutting down.", flush=True)
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
