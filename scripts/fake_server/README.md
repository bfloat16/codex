# Local protocol tests

Run these commands from the repository root with Python 3.10 or newer.

```bash
python -m scripts.fake_server --port 8787 --style anthropic
python -m scripts.fake_server --help
```

The HTTP process serves both `/v1/messages` and `/v1/responses`. `--style` selects the example Codex configuration. Use `--write-config` with a new, empty directory because it writes `config.toml`. Use an isolated working directory for CLI scenarios that edit files or run commands. The `echo hello` scenario only returns text. `GET /_fake/audit` returns the request audit and `POST /_fake/reset` clears it.

The `messages` and `responses` modules translate requests and generate events. `validation` checks the request shape. `scenarios` controls tool calls and simulated interruptions. `audit` checks history and tool pairing. Token counts and signatures are simulated. Structured output fixtures support simple JSON types, objects, empty arrays, constants, enums and the first `anyOf` branch. They do not implement a general JSON Schema validator.

With `web_search = "live"`, send `web-test` to exercise a paused Messages search and citation replay. The fixture uses a fixed search result and makes no external request. With `compact = "remotev1"` on a closed-source Messages model, a compaction request returns a signed summary. The server verifies the signature when the summary is replayed. The input count fixtures are available at `/v1/messages/count_tokens` and `/v1/responses/input_tokens`.

## Tests

```bash
cargo build -p codex-cli --bin codex
python -m unittest discover -s scripts/fake_server/tests
```

CLI tests use `target/debug/codex` or `target/release/codex` and temporary Codex homes. The `mcp-test` scenario targets the `fixture_b` stdio server created by `tests/test_mcp.py`. The SDK checks skip clients that are not installed. To run them in an isolated environment with both official Python packages, use the following command.

```bash
uv run --no-project --with anthropic --with openai python -m unittest scripts.fake_server.tests.test_sdk
```

The separate WebSocket fixture uses the optional `websockets` package and listens on `/v1/responses`.

```bash
uv run --no-project --with 'websockets>=15' python -m scripts.fake_server.websocket
```
