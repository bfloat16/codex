# Compile

This repository is a standalone Rust Cargo workspace (`Cargo.toml` at the root, crates under `crates/`).

```shell
git clone https://github.com/bfloat16/codex.git
cd codex

rustup component add rustfmt clippy
cargo install --locked just
cargo install --locked cargo-nextest

cargo build --release --bin codex
```

Common development commands (via `justfile`):

```shell
just fmt                 # format Rust, Python scripts, and justfile
just clippy -p codex-cli # lint a specific crate
just test -p codex-tui   # run tests for a specific crate
just test                # run the full workspace test suite
```

# Scope & Fork Cleanup

Based on Codex `0.154.0`, this personal fork is streamlined for local CLI usage (`codex`, `codex exec`, `codex review`), `codex app-server`, and `codex exec-server`:

- **Authentication**: keeps only OpenAI official OAuth (browser login and `codex login --device-auth`), OpenAI official API keys (`codex login --with-api-key` / `OPENAI_API_KEY`), and custom `model_provider` entries in `config.toml`.
- **Workspace & build**: flattened to a standard Cargo workspace under `crates/` with Bazel and GitHub Actions CI removed.
- **Trimmed features**: removes `codex mcp-server`, Code Mode / V8 (`rusty_v8`), Plugins / Marketplaces, ChatGPT Apps / Connectors, Cloud tasks and cloud config sync, Voice / Desktop / Daemon / Remote Control, SDKs / npm wrappers, Ollama / LM Studio / OSS shortcuts, External Agent Migration, and TUI Pets.
- **Local model catalog**: loads model definitions from `model_catalog_json` or the bundled `crates/models-manager/models.json` without background remote catalog downloads.

# Configuration (`config.toml`)

Codex loads user configuration from `$CODEX_HOME/config.toml` (defaults to `~/.codex/config.toml`, or `$CODEX_HOME/<name>.config.toml` when `--profile <name>` is passed).

Key fork conventions:

- `model_provider` is resolved from `config.toml` (not `-c model_provider=...` overrides); inside an interactive session you can switch providers with `/provider`.
- Unknown `-c` keys are ignored so shared CLI invocations remain portable.
- Hook discovery is confined to `$CODEX_HOME/hooks.json`.

Example `$CODEX_HOME/config.toml`:

```toml
# Default model & provider
model = "gpt-5"
model_provider = "openai"              # or a custom key under [model_providers.*]
model_reasoning_effort = "medium"      # low | medium | high | xhigh
# model_catalog_json = "/path/to/models.json"

# Optional context window & auto-compaction overrides
# model_context_window = 400000
# model_auto_compact_token_limit = 320000

# Sandbox & approval defaults
sandbox_mode = "workspace-write"       # read-only | workspace-write | danger-full-access
approval_policy = "on-request"         # untrusted | on-request | never

# Custom OpenAI-compatible provider (Responses API: POST /responses)
[model_providers.custom]
name = "custom"
# type = "openai_style"                # default; omit or set explicitly
base_url = "https://api.example.com/v1"
wire_api = "responses"
env_key = "CUSTOM_API_KEY"             # read Bearer token from this environment variable
# requires_openai_auth = false
# env_http_headers = { "X-Custom-Header" = "CUSTOM_HEADER_ENV" }
# compact = "local"                    # local | remote (override compaction strategy)

# Anthropic Messages API provider (POST /messages)
[model_providers.anthropic]
name = "Anthropic"
type = "anthropic_style"
base_url = "https://api.anthropic.com/v1"
env_key = "ANTHROPIC_API_KEY"          # sent via x-api-key; anthropic-version is added automatically
# http_headers = { "anthropic-beta" = "..." }
# compact = "local"

# Local stdio MCP server
[mcp_servers.my_tool]
enabled = true
command = "uvx"
args = ["my-mcp-server", "stdio"]
env_vars = ["MY_TOOL_TOKEN"]
env = { LOG_LEVEL = "info" }
tool_timeout_sec = 120.0

[tui]
alternate_screen = "always"            # always | never | auto
resume_cwd = "session"                 # session | current (prompt if omitted)
status_line = [
    "model-with-reasoning",
    "current-dir",
    "context-used",
    "context-window-size",
]

[features]
# Fallback to Linux Landlock if bubblewrap >= 0.5.0 is unavailable
# use_legacy_landlock = true
```

The complete JSON Schema for `config.toml` lives at `crates/core/config.schema.json`.

# Remote Environments (`environments.toml`)

`$CODEX_HOME/environments.toml` lets a local Codex client (which talks to your LLM API directly) execute shell commands and filesystem operations on one or more remote hosts running `codex exec-server`, without requiring outbound LLM API access or reverse port forwarding on the remote machine.

## File schema

- Top-level fields:
  - `default` (optional, default `"local"`): default environment id used when `--env` is not passed; set `"none"` to disable default execution environments.
  - `include_local` (optional, default `true`): whether the built-in `local` environment is registered.
- Each `[[environments]]` entry must define `id` (ASCII letters, digits, `-`, `_`; `local` and `none` are reserved) and **exactly one** transport:
  - **Stdio transport (recommended for SSH)**: `program`, optional `args`, `env`, `cwd` (local spawn directory), and `initialize_timeout_sec`. Connections are lazy and only spawned when the environment is selected.
  - **WebSocket transport**: `url` (`ws://` or `wss://`), optional `connect_timeout_sec` and `initialize_timeout_sec`.

## Example `$CODEX_HOME/environments.toml`

Keep `default = "local"` so normal `codex` launches stay purely local and only connect remotely when you pass `--env`:

```toml
default = "local"
include_local = true

# Linux / macOS OpenSSH (works with ssh_config ControlMaster connection sharing)
[[environments]]
id = "dev-gpu"
program = "ssh"
args = [
    "-o", "BatchMode=yes",
    "-T",
    "dev-gpu",
    "/home/dev/.local/bin/codex exec-server --listen stdio --cwd /home/dev/project",
]
initialize_timeout_sec = 30

# Windows PuTTY / plink (reuses an open PuTTY session with Connection Sharing enabled)
[[environments]]
id = "dev-gpu-win"
program = "C:\\path\\to\\plink.exe"
args = [
    "-load", "dev-gpu",
    "-share",
    "-batch",
    "-T",
    "/home/dev/.local/bin/codex exec-server --listen stdio --cwd /home/dev/project",
]
initialize_timeout_sec = 30

# Optional: direct WebSocket exec-server
# [[environments]]
# id = "ws-runner"
# url = "ws://127.0.0.1:8765"
# connect_timeout_sec = 10
# initialize_timeout_sec = 30
```

## Remote host setup & CLI usage

1. Build and install `codex` on the remote Linux host so `codex exec-server --listen stdio --cwd <dir>` is available.
2. For Linux sandboxing (`read-only` / `workspace-write`), install `bubblewrap` (`bwrap`) `>= 0.5.0` (recommended `>= 0.9.0`) on `PATH` **outside** the target working directory (for example `/usr/local/bin/bwrap`), or set `features.use_legacy_landlock = true` in `config.toml`.
3. Select environments per invocation with `--env` (comma-separated or repeated; the first entry is the primary environment):

```shell
# Local only (default)
codex

# Remote only (isolated from local filesystem)
codex --env dev-gpu -C /home/dev/project

# Remote primary + local accessible on demand via environment_id="local"
codex --env "dev-gpu,local" -C /home/dev/project
# Or repeat --env (avoids comma splitting in PowerShell wrapper functions)
codex --env dev-gpu --env local -C /home/dev/project

# Local primary + remote accessible on demand via environment_id="dev-gpu"
codex --env "local,dev-gpu"

# Non-interactive remote run
codex exec --env dev-gpu -C /home/dev/project "run uname -a and cargo test"

# Resume on a remote environment (pass -C when tui.resume_cwd = "current")
codex --env dev-gpu -C /home/dev/project resume
```

# Model Catalog Overrides (`models_modified.json`)

`$CODEX_HOME/models_modified.json` is an optional user-scoped overlay applied on top of whichever base model catalog is loaded (`model_catalog_json`, `$CODEX_HOME/models.json`, or the bundled `crates/models-manager/models.json`). It lets you tweak existing models or register custom models without maintaining a full copy of `models.json`.

## Supported shapes & merge behavior

- **Three accepted top-level JSON formats**:
  - Wrapped array: `{"models": [{"slug": "...", ...}]}` (an optional top-level `"$schema"` key is ignored)
  - Slug map: `{"<slug>": {...}}` (`slug` inside each object is optional and must match the key if present)
  - Top-level array: `[{"slug": "...", ...}]`
- **Existing `slug` (deep merge)**: nested JSON objects merge recursively—only the fields you specify are overridden or added while unspecified sibling fields are preserved. Set an optional field to `null` to clear it.
- **New `slug` (custom model)**: initialized from a visible default `ModelInfo` template (`visibility = "list"`, `open_source = false`) with your fields applied on top.
- **Open-source model flag (`"open_source": true`)**: marks a model as open-source (default `false`), which:
  - Omits `reasoning.encrypted_content` from Responses API `include` requests.
  - Allows unsigned thinking replay (`AllowUnsigned` instead of `SignedOnly`) on `anthropic_style` providers.
  - Forces local compaction (`CompactionMode::Local`) instead of remote compaction.
  - Prevents mixing open-source and closed-source models within the same session.
- **Legacy `base_instructions` shorthand**: a top-level `base_instructions` string is automatically mapped to `model_messages.instructions_template` unless `model_messages.instructions_template` is also explicitly provided.
- Missing files are silently skipped; malformed JSON or invalid field types fail with an error.

## Examples

Modify an existing model and register a custom model (`{"models": [...]}` form):

```json
{
  "models": [
    {
      "slug": "gpt-5",
      "context_window": 400000,
      "auto_compact_token_limit": 320000,
      "model_messages": {
        "persistent_turn_budget": {
          "budget_seconds": 172800
        }
      }
    },
    {
      "slug": "my-org/custom-coder",
      "display_name": "Custom Coder",
      "open_source": true,
      "context_window": 131072,
      "default_reasoning_level": "medium",
      "supported_reasoning_levels": [
        { "effort": "low", "description": "Fast" },
        { "effort": "medium", "description": "Balanced" },
        { "effort": "high", "description": "Deep reasoning" }
      ]
    }
  ]
}
```

Compact slug-map form (override instructions and clear a nested optional field with `null`):

```json
{
  "gpt-5": {
    "base_instructions": "Custom system prompt...",
    "model_messages": {
      "persistent_turn_budget": null
    }
  }
}
```

# New Features

## A more capable terminal workspace

- An owned full-screen terminal keeps the conversation viewport available for history navigation, mouse-wheel scrolling, text selection, and copy-friendly raw mode.
- The persistent `/diff` panel docks beside the conversation, lists changed and untracked files, supports navigation and refresh, and preserves the selected file while the working tree changes.
- File changes and tool output are grouped and folded independently, with live activity and clearer waiting states for long-running background terminals.
- Permission mode, plan mode, model, and provider controls can be changed during an active session without losing the current conversation context. `/provider` switches among configured providers for the current session.

## Rewind and recovery

- A staged, Claude-style rewind picker lives below the composer and summarizes both conversation and file changes.
- Prompt edits can be rolled back in place, while turn-scoped file checkpoints preview, restore, or discard changes with conflict and unavailable states reported explicitly.
- Rewind handles completed, interrupted, partial, steered, paginated, and output-free turns; the selected transcript snapshot remains stable even when an Esc interruption arrives while rollback is pending.
- Safety-buffered requests show progress and can offer one retry with a faster model by forking from the source thread.

## Model lifecycle and context

- Model metadata and context-window defaults have been refreshed, including models with context windows up to one million tokens; the status line can show usage and remaining capacity.
- Compaction is now explicit and observable, with local, remote v1, and remote v2 modes, lifecycle progress, token accounting, and model-aware fallback behavior.
- Active turns can refresh runtime settings and switch providers, request retries use bounded budgets, and request progress reports bytes sent and received.
- Environment metadata (platform, path convention, and shell flavor) is supplied to the model, and shell guidance adapts to Windows Git Bash and PowerShell.
- Subagents start with fresh v2 contexts by default; parallel tools, unified-exec waits, background-terminal polling, and session shutdown checkpoints have more consistent lifecycle handling.
- Restricted commands are approved before execution, MCP execution authority can switch without reconnecting, and hook discovery is confined to `CODEX_HOME`.
- Project instructions accept `AGENTS.md` first and use `CLAUDE.md` as a built-in fallback. Unknown `-c` configuration keys are ignored so shared configuration can be reused safely.

## App Server and storage

- Threads can be reverted in place while preserving durable history and reload state.
- App Server v2 exposes provider and request lifecycle notifications, configurable compaction, thread provider updates, and file-change read/restore/discard APIs.
- A dedicated file-checkpoint store records create, update, and delete operations and reports which files are restorable, conflicting, or unavailable.
- Canonical file-change history is reconstructed correctly after reload, and generated JSON/TypeScript schemas stay aligned with the protocol.

# Special Thanks
 - [TheSmallHanCat](https://github.com/TheSmallHanCat)
 - [Cometix Codex](https://linux.do/t/topic/1481797)
 - [LINUX DO](https://linux.do/)
