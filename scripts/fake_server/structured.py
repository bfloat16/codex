"""Small deterministic output fixtures for JSON Schema requests on either API."""

import json
from typing import Any


def _example(schema: dict) -> Any:
    if not isinstance(schema, dict):
        raise ValueError("Expected an object for each schema")
    if "const" in schema:
        return schema["const"]
    if "enum" in schema:
        values = schema["enum"]
        if not isinstance(values, list) or not values:
            raise ValueError("Expected a non-empty enum")
        return values[0]
    if "anyOf" in schema:
        choices = schema["anyOf"]
        if not isinstance(choices, list) or not choices:
            raise ValueError("Expected non-empty anyOf")
        return _example(choices[0])
    kind = schema.get("type")
    if isinstance(kind, list) and kind:
        kind = kind[0]
    if kind == "object":
        properties = schema.get("properties", {})
        if not isinstance(properties, dict):
            raise ValueError("Expected schema.properties to be an object")
        return {key: _example(field) for key, field in properties.items()}
    if kind == "array":
        return []
    if kind == "string":
        return "example"
    if kind in ("integer", "number"):
        return 0
    if kind == "boolean":
        return True
    if kind == "null":
        return None
    raise ValueError(f"Unsupported fake server schema type: {kind}")


def structured_output(body: dict) -> str | None:
    messages = "messages" in body
    config = body.get("output_config" if messages else "text")
    if config is None:
        return None
    if not isinstance(config, dict):
        raise ValueError("Expected output options to be an object")
    fmt = config.get("format")
    if fmt is None or fmt == {"type": "text"}:
        return None
    if not messages and fmt == {"type": "json_object"}:
        return "{}"
    if not isinstance(fmt, dict) or fmt.get("type") != "json_schema":
        raise ValueError("Expected a JSON schema output format")
    if not messages and not isinstance(fmt.get("name"), str):
        raise ValueError("Missing text.format.name")
    return json.dumps(_example(fmt.get("schema")), ensure_ascii=False)
