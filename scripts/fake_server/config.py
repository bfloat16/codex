from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_HOST = "127.0.0.1"
DEFAULT_PORT = 8787
DEFAULT_MODEL = "gpt-6.3-astra"


@dataclass
class ServerConfig:
    host: str = DEFAULT_HOST
    port: int = DEFAULT_PORT
    model: str = DEFAULT_MODEL
    reasoning_mode: str = "auto"
    chunk_delay: float = 0.35
    bg_sleep_seconds: int = 14
    verbose: bool = False


def render_codex_config(
    host: str,
    port: int,
    model: str,
    *,
    api_style: str = "openai_style",
    reasoning_mode: str = "auto",
) -> str:
    provider_id = "fake_anthropic" if api_style == "anthropic_style" else "fake_local"
    provider_name = (
        "Fake Local Anthropic Server"
        if api_style == "anthropic_style"
        else "Fake Local OpenAI Server"
    )
    path_suffix = (
        f"/{reasoning_mode}" if reasoning_mode in ("encrypted", "unencrypted") else ""
    )
    return (
        f'model = "{model}"\n'
        f'model_provider = "{provider_id}"\n'
        "\n"
        f"[model_providers.{provider_id}]\n"
        f'name = "{provider_name}"\n'
        f'type = "{api_style}"\n'
        f'base_url = "http://{host}:{port}/v1{path_suffix}"\n'
        'wire_api = "responses"\n'
        "requires_openai_auth = false\n"
        "stream_max_retries = 0\n"
        "request_max_retries = 0\n"
    )
