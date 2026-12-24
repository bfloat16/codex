set positional-arguments
export CODEX_REPO_ROOT := justfile_directory()
export JUST_SHELL := justfile_directory() / "scripts/just-shell.py"
set shell := ["python3", "-c", 'import os, runpy; runpy.run_path(os.environ["JUST_SHELL"], run_name="__main__")']
set windows-shell := ["python", "-c", 'import os, runpy; runpy.run_path(os.environ["JUST_SHELL"], run_name="__main__")']

rust_min_stack := "8388608" # 8 MiB
python := if os_family() == "windows" { "python" } else { "python3" }

# Display help
help:
    just -l

# `codex`
alias c := codex
codex *args:
    cargo run --bin codex -- {args}

# `codex exec`
exec *args:
    cargo run --bin codex -- exec {args}

# Start `codex exec-server` and run codex-tui.
[no-cd]
[positional-arguments]
[unix]
tui-with-exec-server *args:
    {{ justfile_directory() }}/scripts/run_tui_with_exec_server.sh "$@"

# Run the CLI version of the file-search crate.
file-search *args:
    cargo run --bin codex-file-search -- {args}

# Format the justfile, Rust, and Python scripts.
fmt:
    @{{ python }} scripts/format.py

# Check formatting without modifying files.
fmt-check:
    @{{ python }} scripts/format.py --check

fix *args:
    cargo clippy --fix --tests --allow-dirty {args}

clippy *args:
    cargo clippy --tests {args}

[unix]
install:
    rustup show active-toolchain
    cargo fetch

[windows]
install:
    #!powershell.exe -File
    $pwsh = Get-Command pwsh.exe -ErrorAction SilentlyContinue
    if (-not $pwsh) {
        winget install --exact --id Microsoft.PowerShell --source winget --accept-package-agreements --accept-source-agreements
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    rustup show active-toolchain
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    cargo fetch
    exit $LASTEXITCODE

# Run nextest with --no-fail-fast so all tests are run.
#
# Run `cargo install --locked cargo-nextest` if you don't have it installed.
# Prefer this for routine local runs. Workspace crate features are banned, so
# there should be no need to add `--all-features`.
[unix]
test *args:
    #!/usr/bin/env bash
    set -u
    test_tmp_root="$(cd "${TMPDIR:-/tmp}" && pwd -P)"
    codex_test_tmp="$(mktemp -d "$test_tmp_root/codex-tests.XXXXXX")"
    case "$codex_test_tmp" in
        "$test_tmp_root"/codex-tests.*) ;;
        *) echo "refusing to clean unexpected test temp directory: $codex_test_tmp" >&2; exit 1 ;;
    esac
    cleanup_test_tmp() {
        status=$?
        rm -rf -- "$codex_test_tmp" || status=$?
        trap - EXIT
        exit "$status"
    }
    trap cleanup_test_tmp EXIT
    export TMPDIR="$codex_test_tmp"
    export TMP="$codex_test_tmp"
    export TEMP="$codex_test_tmp"
    RUST_MIN_STACK={{ rust_min_stack }} NEXTEST_PROFILE=local cargo nextest run --no-fail-fast "$@"

[windows]
test *args:
    #!powershell.exe -File
    $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar)
    $testTemp = Join-Path $tempRoot ("ct-" + ([guid]::NewGuid().ToString("N").Substring(0, 8)))
    New-Item -ItemType Directory -Path $testTemp -ErrorAction Stop | Out-Null
    $testTemp = (Resolve-Path -LiteralPath $testTemp -ErrorAction Stop).Path
    if ((Split-Path -Parent $testTemp).TrimEnd([IO.Path]::DirectorySeparatorChar, [IO.Path]::AltDirectorySeparatorChar) -ne $tempRoot) {
        throw "refusing to clean unexpected test temp directory: $testTemp"
    }

    $env:TEMP = $testTemp
    $env:TMP = $testTemp
    $env:TMPDIR = $testTemp
    $env:RUST_MIN_STACK = "{{ rust_min_stack }}"
    $env:NEXTEST_PROFILE = "local"
    $exitCode = 1
    try {
        cargo nextest run --no-fail-fast @args
        $exitCode = $LASTEXITCODE
    } finally {
        $cleanupError = $null
        foreach ($attempt in 1..5) {
            try {
                Remove-Item -LiteralPath $testTemp -Recurse -Force -ErrorAction Stop
                $cleanupError = $null
                break
            } catch {
                $cleanupError = $_
                if ($attempt -lt 5) {
                    Start-Sleep -Milliseconds 200
                }
            }
        }
        if ($null -ne $cleanupError) {
            Write-Error "failed to clean test temp directory ${testTemp}: $cleanupError"
            if ($exitCode -eq 0) {
                $exitCode = 1
            }
        }
    }
    exit $exitCode

# Run explicit workspace benchmark targets.
bench *args:
    cargo bench --workspace --bench '*' {args}

# Run benchmark targets once to ensure they start successfully.
bench-smoke:
    just bench -- --test

# Regenerate the json schema for config.toml from the current config types.
write-config-schema:
    cargo run -p codex-config-schema --bin codex-write-config-schema

# Regenerate vendored app-server protocol schema artifacts.
write-app-server-schema *args:
    cargo run -p codex-app-server-protocol --bin write_schema_fixtures -- {args}

[no-cd]
write-hooks-schema:
    cargo run --manifest-path {{ justfile_directory() }}/Cargo.toml -p codex-hooks --bin write_hooks_schema_fixtures

# Tail logs from the state SQLite database
[unix]
log *args:
    if [ "${1:-}" = "--" ]; then shift; fi; cargo run -p codex-cli --bin logs_client -- "$@"

[windows]
log *args:
    $forwarded_args = @($args | Select-Object -Skip 1); if ($forwarded_args.Count -gt 0 -and $forwarded_args[0] -eq "--") { $forwarded_args = @($forwarded_args | Select-Object -Skip 1) }; cargo run -p codex-cli --bin logs_client -- @forwarded_args
