import datetime as dt
import hashlib
import json
import uuid
from typing import Any


def utc_now() -> str:
    return dt.datetime.now(tz=dt.timezone.utc).strftime("%H:%M:%S.%f")[:-3]


def short_hash(value: Any) -> str:
    encoded = json.dumps(
        value, ensure_ascii=False, sort_keys=True, separators=(",", ":")
    ).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()[:10]


def make_id(prefix: str) -> str:
    return f"{prefix}_{uuid.uuid4().hex[:10]}"


def estimate_request_input_tokens(raw_body: bytes) -> int:
    return max(128, (len(raw_body) + 3) // 4)
