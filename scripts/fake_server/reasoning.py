import base64
import hashlib
import hmac
import json
import uuid
from typing import Any

FAKE_CRYPTO_SECRET = b"codex-fake-llm-server-hmac-key-v1"
OPENAI_ENCRYPTED_PREFIX = "gAAAAA"
ANTHROPIC_SIGNATURE_PREFIX = "EqoBCgIY"
ANTHROPIC_REDACTED_PREFIX = "EmwKAhgB"
ANTHROPIC_COMPACTION_PREFIX = "EuYBCkQY"
OSS_MODEL_HINTS = (
    "oss",
    "open",
    "deepseek",
    "qwen",
    "kimi",
    "glm",
    "minimax",
    "llama",
    "mistral",
)


def _sign_blob(prefix: str, payload: dict[str, Any]) -> str:
    raw = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    mac = hmac.new(FAKE_CRYPTO_SECRET, raw, hashlib.sha256).digest()
    encoded = base64.b64encode(mac + raw).decode("ascii")
    return f"{prefix}{encoded}"


def _verify_blob(prefix: str, token: str) -> tuple[bool, dict[str, Any] | str]:
    if not isinstance(token, str) or not token.startswith(prefix):
        return False, f"missing prefix `{prefix}`"
    try:
        decoded = base64.b64decode(token[len(prefix) :], validate=True)
    except Exception as err:
        return False, f"invalid base64: {err}"
    if len(decoded) <= 32:
        return False, "payload too short"
    mac, raw = decoded[:32], decoded[32:]
    expected = hmac.new(FAKE_CRYPTO_SECRET, raw, hashlib.sha256).digest()
    if not hmac.compare_digest(mac, expected):
        return False, "HMAC mismatch"
    try:
        payload = json.loads(raw.decode("utf-8"))
    except Exception as err:
        return False, f"invalid JSON payload: {err}"
    if not isinstance(payload, dict):
        return False, "payload is not an object"
    return True, payload


def encrypt_openai_reasoning(plaintext: str) -> str:
    return _sign_blob(
        OPENAI_ENCRYPTED_PREFIX,
        {
            "v": 1,
            "kind": "openai_reasoning",
            "text": plaintext,
            "nonce": uuid.uuid4().hex[:8],
        },
    )


def verify_openai_reasoning(blob: str) -> tuple[bool, str]:
    ok, payload = _verify_blob(OPENAI_ENCRYPTED_PREFIX, blob)
    if not ok or not isinstance(payload, dict):
        return False, str(payload)
    if payload.get("kind") != "openai_reasoning":
        return False, f"unexpected kind `{payload.get('kind')}`"
    return True, str(payload.get("text", ""))


def sign_anthropic_thinking(thinking: str) -> str:
    mac = hmac.new(
        FAKE_CRYPTO_SECRET, thinking.encode("utf-8"), hashlib.sha256
    ).digest()
    return f"{ANTHROPIC_SIGNATURE_PREFIX}{base64.b64encode(mac).decode('ascii')}"


def verify_anthropic_thinking_signature(thinking: str, signature: str) -> bool:
    if not isinstance(signature, str) or not signature.isascii():
        return False
    expected = sign_anthropic_thinking(thinking)
    return hmac.compare_digest(expected, signature)


def sign_anthropic_compaction(summary: str) -> str:
    # Distinguish successive compactions even though the fixture summary is fixed.
    return _sign_blob(
        ANTHROPIC_COMPACTION_PREFIX,
        {"kind": "compaction", "text": summary, "nonce": uuid.uuid4().hex},
    )


def verify_anthropic_compaction(summary: str, signature: str) -> bool:
    ok, payload = _verify_blob(ANTHROPIC_COMPACTION_PREFIX, signature)
    return (
        ok
        and isinstance(payload, dict)
        and payload.get("kind") == "compaction"
        and payload.get("text") == summary
        and signature == _sign_blob(ANTHROPIC_COMPACTION_PREFIX, payload)
    )


def encrypt_anthropic_redacted_thinking(plaintext: str) -> str:
    return _sign_blob(
        ANTHROPIC_REDACTED_PREFIX,
        {
            "v": 1,
            "kind": "anthropic_redacted_thinking",
            "text": plaintext,
            "nonce": uuid.uuid4().hex[:8],
        },
    )


def verify_anthropic_redacted_thinking(data: str) -> tuple[bool, str]:
    ok, payload = _verify_blob(ANTHROPIC_REDACTED_PREFIX, data)
    if not ok or not isinstance(payload, dict):
        return False, str(payload)
    if payload.get("kind") != "anthropic_redacted_thinking":
        return False, f"unexpected kind `{payload.get('kind')}`"
    return True, str(payload.get("text", ""))


def resolve_reasoning_mode(
    path: str,
    api_style: str,
    body: dict[str, Any],
    configured_mode: str,
) -> tuple[str, bool]:
    """Resolve `(mode_label, encrypted)` for the current request."""
    if "/encrypted/" in path:
        encrypted = True
    elif "/unencrypted/" in path:
        encrypted = False
    elif configured_mode == "encrypted":
        encrypted = True
    elif configured_mode == "unencrypted":
        encrypted = False
    elif api_style == "openai_style":
        include = body.get("include")
        # Official Responses now returns encrypted reasoning by default.
        model = str(body.get("model", "")).lower()
        encrypted = "reasoning.encrypted_content" in (include or []) or not any(
            hint in model for hint in OSS_MODEL_HINTS
        )
    else:
        model = str(body.get("model", "")).lower()
        encrypted = not any(hint in model for hint in OSS_MODEL_HINTS)

    prefix = "anthropic" if api_style == "anthropic_style" else "openai"
    suffix = "encrypted" if encrypted else "unencrypted"
    return f"{prefix}_{suffix}", encrypted
