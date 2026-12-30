# Codex (Personal Fork)

Personal Rust fork based on Codex `0.154.0`, focused on local CLI workflows (`codex`, `codex exec`, `codex review`), `codex app-server`, and `codex exec-server`.

---

## Build & Development

Standalone Cargo workspace (`Cargo.toml` at the root, crates under `crates/`).

```shell
git clone https://github.com/bfloat16/codex.git
cd codex

rustup component add rustfmt clippy
cargo install --locked just
cargo install --locked cargo-nextest

cargo build --release --bin codex
```

Common `justfile` commands:

```shell
just fmt                 # format Rust, Python scripts, and justfile
just clippy -p codex-cli # lint a specific crate
just test -p codex-tui   # run tests for a specific crate
just test                # run the full workspace test suite
```

---

## Fork Scope & Removals

- **Supported authentication**: OpenAI official OAuth (browser login and `codex login --device-auth`), OpenAI API key (`codex login --with-api-key` / `OPENAI_API_KEY`), and custom `model_provider` entries in `config.toml`.
- **Workspace**: flattened Cargo workspace under `crates/`; Bazel and GitHub Actions CI are removed.
- **Removed subsystems**: `codex mcp-server`, Code Mode / V8 (`rusty_v8`), Plugins / Marketplaces, ChatGPT Apps / Connectors, Cloud tasks and cloud config sync, Memories (`memories_1.sqlite`), Voice / Desktop / Remote Control, SDKs / npm wrappers, Ollama / LM Studio / OSS shortcuts, External Agent Migration, and TUI Pets.
- **Local-only model catalog**: loads from `model_catalog_json`, `$CODEX_HOME/models.json`, or the bundled `crates/models-manager/models.json` (plus optional `$CODEX_HOME/models_modified.json` overlay). No background remote catalog downloads.
- **Project instructions**: loads `AGENTS.md` first, falling back to `CLAUDE.md`.
- **Hooks**: discovered only from `$CODEX_HOME/hooks.json` (no project-local `.codex/hooks.json`).
- **Config overrides**: `model_provider` is read from `config.toml` (not `-c model_provider=...`); unknown `-c` keys are ignored.

---

## Features Added / Modified in This Fork

### 1. Subagents & Background Tasks

- **Subagents (`agent`, `send_message`, `task_stop`)**:
  - Built-in roles: `general-purpose`, `Explore` (read-only), and `Plan` (read-only), plus custom TOML roles under `$CODEX_HOME/agents/*.toml` or `[agents.<name>]` in `config.toml`.
  - Agents run in the background by default (`run_in_background: true`) so they do not block the main thread. Set `run_in_background: false` when the next step directly depends on the result.
  - Supports isolated git worktrees (`isolation: "worktree"`), context forking (`fork_context: true`), and continuing/resuming finished agents via `send_message`.
  - When a background subagent finishes, fails, or is stopped, it injects a `<task-notification>` into the main session (automatically waking an idle main thread) and writes a completion line to the main transcript.
- **Background shells, monitors, and MCP tasks**:
  - `exec_command` supports `run_in_background: true`, auto-backgrounds after `yield_time_ms` (default 120s, max 600s; 10s floor on Windows), and persists large outputs to disk.
  - `monitor` watches recurring stdout lines from a shell command, WebSocket messages, or progress updates from a running MCP task and delivers events as `<task-notification>`.
  - `task_stop` stops running subagents, background shells/monitors, or MCP tasks.
  - Set `CODEX_DISABLE_BACKGROUND_TASKS=1` to disable background execution globally (timeouts kill instead of auto-backgrounding).
- **TUI background controls**:
  - `Ctrl+B`: move currently running foreground shell, subagent, or MCP call to the background.
  - `Ctrl+X Ctrl+K`: stop running background subagents (with confirmation).
  - **Bottom AgentPanel**: shows live running subagents; click or navigate into any subagent to view its own hydrated transcript, live status banner, and interact with it, then switch back to `main`.
  - `/tasks` and `/agents`: inspect running and recently completed shells, monitors, subagents, and MCP tasks, view output, or stop tasks.
  - **Exit confirmation**: exiting (`/quit`, `/exit`, or double-press `Ctrl+C`/`Ctrl+D`) while background work is running opens a confirmation dialog (`Exit and stop tasks`, `Move to background and exit` when attached to a local daemon, or `Stay`). Pressing `Ctrl+C`/`Ctrl+D` again while the dialog is open stops tasks and exits.

### 2. Safety, File Deletion Approval & Hooks

- **Mandatory file-deletion approval**:
  - File deletions via shell commands (`rm`, `Remove-Item`, `git rm`, `find -delete`, nested shell wrappers, encoded PowerShell, etc.) and `apply_patch` are blocked outright in `read-only` mode.
  - In writable modes, deletions require explicit human approval even under `--yolo` / `approval_policy = "never"`, with matched deletion tokens highlighted in the approval prompt and no "always allow" shortcut.
  - Pass `--dangerously-bypass-deletion-approval` to let the active approval policy handle deletions without forcing confirmation (read-only mode and explicit `Forbidden` policy rules still block deletions).
- **Hook controls**:
  - `--dangerously-bypass-hook-trust`: run enabled hooks without persisted trust review for this invocation.
  - `--disable-hooks`: disable all hooks (`CodexHooks`, legacy `notify`, and startup hook review) for this invocation.

### 3. Rewind & File Checkpoints

- Press `Esc` twice (or run `/rewind`) to open the staged rewind picker below the composer.
- Rewinds both conversation history and turn-scoped file checkpoints (create / update / delete), with preview, restore, or discard options and conflict reporting.
- Supports rewinding across compactions and mid-turn steered prompts, as well as interrupted, partial, and output-free turns.

### 4. Interactive TUI & Slash Commands

- **Owned full-screen terminal**: mouse-wheel scrolling, text selection copy, and raw copy mode (`tui.alternate_screen = "always" | "never" | "auto"`).
- **Status banner**: live spinner, directional token counters, thinking indicator, request progress, stall warning, and retry countdown.
- **Tool folding & large output**: consecutive tool calls and file edits fold cleanly; oversized tool/command outputs are saved to disk with truncated previews.
- **External editor (`Ctrl+G`)**: opens the current draft in `$VISUAL` / `$EDITOR` (or falls back automatically to `notepad.exe` on Windows, `nano`/`vim`/`vi`/`open -W -t` on macOS, and `sensible-editor`/`nano`/`vim`/`vi` on Linux). Save and close to populate the composer without auto-submitting, avoiding accidental sends when pasting multi-line prompts.
- **Auto-resume after quota reset**: enable `tui.auto_resume_on_usage_limit = true` (or toggle `Auto-resume after quota reset` in `/config`) to poll usage every 60 seconds after a subscription `UsageLimitExceeded` error and automatically continue once quota resets (capped at 3 consecutive auto-resumes; press `Esc` or send a message to cancel).
- **`ask_user_question` dialog**: interactive multi-choice and free-text prompt supporting partial answers.
- **Key slash commands**:
  - `/config`: full-screen tabbed settings screen (model, reasoning effort, per-model auto-compact token limits, sandbox/approval, TUI options).
  - `/diff`: persistent side panel listing modified and untracked files with live refresh.
  - `/provider`: switch between configured `model_providers` during a session.
  - `/persistent`: toggle `persistent` reasoning effort (e.g. `gpt-6.3-astra`, which includes an auto-renewing 12-hour turn budget; no manual timer setup required).
  - `/tasks`, `/agents`, `/rewind`, `/compact`, `/clear`, `/quit` (`/exit`).

### 5. Providers, Reasoning & Multi-Modal Input

- **Dual wire protocols**:
  - `openai_style`: OpenAI Responses API (`POST /responses`).
  - `anthropic_style`: Anthropic Messages API (`POST /messages`, `x-api-key` + `anthropic-version`).
- **Reasoning & token accounting**: full encrypted and unencrypted reasoning round-trip across OpenAI and Anthropic providers, with local and remote compaction (`local`, remote v1/v2) and per-model `auto_compact_token_limit`.
- **Audio & image input**: attach images (`-i` / `--image`) and audio (`--audio`) from the CLI or TUI, with `view_audio` and `compact_audio` tool support.
- **Windows shell handling**: injects `<platform_os>`, `<path_convention>`, and `<shell_flavor>` into `<environment_context>`, adapts guidance to Git Bash vs PowerShell, and avoids silent fallback to `cmd.exe` on unrecognized or mixed-case `shell` arguments.

---

## CLI Usage

### Common Invocations

```shell
# Start interactive TUI
codex

# Resume or fork a previous session
codex resume
codex resume --last
codex fork

# Non-interactive execution & code review
codex exec "run cargo test and fix failures"
codex review

# Attach images or audio
codex -i screenshot.png "explain this error"
codex --audio clip.mp3 "transcribe and summarize"

# Run in a new managed git worktree or grant extra writable directories
codex --worktree
codex --add-dir ../shared-lib

# Start app-server or exec-server
codex app-server
codex exec-server --listen stdio --cwd /path/to/repo
```

### Sandbox, Approval & Hook Flags

These shared flags work across `codex`, `codex resume`, `codex fork`, `codex exec`, and `codex review`:

| Flag | Description |
|---|---|
| `-s`, `--sandbox <MODE>` | Sandbox policy: `read-only`, `workspace-write`, or `danger-full-access` |
| `--approve-for-me` (`--not-so-yolo`) | Route approvals through automatic review with `workspace-write` sandbox |
| `--dangerously-bypass-approvals-and-sandbox` (`--yolo`) | Skip confirmation prompts and run without sandboxing (still prompts on file deletions unless paired with the flag below) |
| `--dangerously-bypass-deletion-approval` | Allow bypassing mandatory file-deletion approval prompts when the active approval policy permits it (read-only mode still blocks deletions) |
| `--dangerously-bypass-hook-trust` | Run enabled hooks without requiring persisted hook trust for this invocation |
| `--disable-hooks` | Disable all hooks for this invocation |
| `-C`, `--cd <DIR>` | Set working directory |
| `-p`, `--profile <NAME>` | Layer `$CODEX_HOME/<NAME>.config.toml` on top of `config.toml` |
| `--env <ENV>` | Select execution environment(s) from `environments.toml` (comma-separated or repeated) |

Example for unattended automation inside an externally sandboxed container:

```shell
codex exec --yolo --dangerously-bypass-deletion-approval --disable-hooks "clean build artifacts and run tests"
```

---

## Configuration (`config.toml`)

Loaded from `$CODEX_HOME/config.toml` (default `~/.codex/config.toml`). Full JSON Schema: `crates/core/config.schema.json`.

```toml
# Default model & provider
model = "gpt-5"
model_provider = "openai"              # or a custom key under [model_providers.*]
model_reasoning_effort = "medium"      # low | medium | high | xhigh | max | ultra | persistent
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
# type = "openai_style"                # default
base_url = "https://api.example.com/v1"
wire_api = "responses"
env_key = "CUSTOM_API_KEY"
# requires_openai_auth = false
# env_http_headers = { "X-Custom-Header" = "CUSTOM_HEADER_ENV" }
# compact = "local"                    # local | remotev1 | remotev2

# Anthropic Messages API provider (POST /messages)
[model_providers.anthropic]
name = "Anthropic"
type = "anthropic_style"
base_url = "https://api.anthropic.com/v1"
env_key = "ANTHROPIC_API_KEY"
# http_headers = { "anthropic-beta" = "..." }
# compact = "local"                    # remotev1 or remotev2 opts into Messages on-demand compaction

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
auto_resume_on_usage_limit = false     # auto-continue once subscription quota resets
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

---

## Remote Environments (`environments.toml`)

`$CODEX_HOME/environments.toml` lets a local Codex client (talking directly to your LLM API) run shell and filesystem operations on remote hosts via `codex exec-server`, without needing outbound LLM API access or reverse port forwarding on the remote machine.

### Schema

- Top-level:
  - `default` (optional, default `"local"`): default environment id when `--env` is omitted; `"none"` disables default environments.
  - `include_local` (optional, default `true`): register the built-in `local` environment.
- `[[environments]]` entries require `id` (ASCII letters, digits, `-`, `_`; `local` and `none` are reserved) and **one** transport:
  - **Stdio (recommended for SSH)**: `program`, optional `args`, `env`, `cwd`, `initialize_timeout_sec`. Spawned lazily when selected.
  - **WebSocket**: `url` (`ws://` or `wss://`), optional `connect_timeout_sec`, `initialize_timeout_sec`.

### Example `$CODEX_HOME/environments.toml`

```toml
default = "local"
include_local = true

# Linux / macOS OpenSSH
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

# Windows PuTTY / plink (reuses an open PuTTY session with Connection Sharing)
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

### Remote Setup & Usage

1. Install `codex` on the remote Linux host so `codex exec-server --listen stdio --cwd <dir>` is runnable.
2. For Linux sandboxing (`read-only` / `workspace-write`), install `bubblewrap` (`bwrap`) `>= 0.5.0` (recommended `>= 0.9.0`) on `PATH` outside the working directory, or set `features.use_legacy_landlock = true`.
3. Select environments with `--env` (first entry is primary):

```shell
codex                                                 # local only
codex --env dev-gpu -C /home/dev/project              # remote only
codex --env "dev-gpu,local" -C /home/dev/project      # remote primary + local on demand
codex --env dev-gpu --env local -C /home/dev/project  # repeated flag (PowerShell-safe)
codex exec --env dev-gpu -C /home/dev/project "run uname -a and cargo test"
codex --env dev-gpu -C /home/dev/project resume
```

---

## Model Catalog Overrides (`models_modified.json`)

`$CODEX_HOME/models_modified.json` is an optional overlay applied on top of the active base catalog (`model_catalog_json`, `$CODEX_HOME/models.json`, or bundled `crates/models-manager/models.json`).

For `anthropic_style`, the merged model's `max_context_window` controls the automatic `context-1m-2025-08-07` beta header. When the maximum is absent, Codex uses the resolved `context_window`. A value of at least 1,000,000 enables the header for any model name. This check runs before local headroom and auto-compaction limits are applied. Codex preserves other configured beta headers. The provider must support the requested window.

Messages uses local compaction by default. Both remote modes use the provider's signed on-demand compaction API (`compact-2026-09-04`). Open-source models retain local compaction. Live web search (`web_search = "live"`) requires an endpoint that supports the Messages web search tool. MCP servers are invoked by Codex.

### Merge Rules

- **Accepted top-level shapes**:
  - Wrapped array: `{"models": [{"slug": "...", ...}]}` (`"$schema"` ignored)
  - Slug map: `{"<slug>": {...}}`
  - Top-level array: `[{"slug": "...", ...}]`
- **Existing `slug`**: deep-merges nested JSON objects; set an optional field to `null` to clear it.
- **New `slug`**: created from a default visible `ModelInfo` template (`visibility = "list"`, `open_source = false`).
- **`"open_source": true`**:
  - Omits `reasoning.encrypted_content` from Responses API `include`.
  - Allows unsigned thinking replay on `anthropic_style` providers.
  - Forces local compaction (`CompactionMode::Local`).
  - Prevents mixing open-source and closed-source models in the same session.
- **`base_instructions` shorthand**: mapped to `model_messages.instructions_template` unless `model_messages.instructions_template` is explicitly set.

### Examples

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

Compact slug-map form:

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

---

## Special Thanks

- [TheSmallHanCat](https://github.com/TheSmallHanCat)
- [Cometix Codex](https://linux.do/t/topic/1481797)
- [LINUX DO](https://linux.do/)
