#!/usr/bin/env bash
set -euo pipefail

# Build and package a self-contained Codex CLI release bundle for Linux / macOS
# following CodexPackageLayout (layoutVersion 1).
#
# Output structure:
#   <output-dir>/codex-<version>-<target>/
#     codex-package.json
#     bin/codex
#     codex-resources/bwrap    (optional on Linux when --build-bwrap or --bwrap-path is used)
#     codex-path/rg            (optional, auto-discovered from PATH unless --no-rg)
#     LICENSE / NOTICE         (if present at repo root)
#   <output-dir>/codex-<version>-<target>.tar.gz
#   <output-dir>/codex-<version>-<target>.tar.gz.sha256

PROFILE="release"
TARGET=""
OUTPUT_DIR="dist"
VERSION_OVERRIDE=""
SKIP_BUILD=0
RG_PATH=""
NO_RG=0
BWRAP_PATH=""
BUILD_BWRAP=0
NO_ARCHIVE=0

usage() {
    cat <<'EOF'
Usage: scripts/package-release.sh [OPTIONS]

Build and package a self-contained Codex CLI bundle (CodexPackageLayout v1).

Options:
  --profile <name>      Cargo profile to build (default: release)
  --target <triple>     Cargo target triple (default: host target from rustc -vV)
  --output-dir <dir>    Output directory for staged bundle & archive (default: dist)
  --version <semver>    Override release version (default: exact git tag on HEAD, else VERSION file)
  --skip-build          Reuse already-built binaries in target/
  --rg-path <path>      Explicit path to ripgrep (rg) binary to bundle in codex-path/
  --no-rg               Do not bundle rg into codex-path/
  --bwrap-path <path>   (Linux) Bundle an existing bubblewrap binary into codex-resources/bwrap
  --build-bwrap         (Linux) Build codex-bwrap first, embed CODEX_BWRAP_SHA256 into codex,
                        and bundle into codex-resources/bwrap
  --no-archive          Only stage directory; skip .tar.gz and .sha256 creation
  -h, --help            Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --profile)
            PROFILE="${2:?--profile requires a value}"
            shift 2
            ;;
        --target)
            TARGET="${2:?--target requires a value}"
            shift 2
            ;;
        --output-dir)
            OUTPUT_DIR="${2:?--output-dir requires a value}"
            shift 2
            ;;
        --version)
            VERSION_OVERRIDE="${2:?--version requires a value}"
            shift 2
            ;;
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        --rg-path)
            RG_PATH="${2:?--rg-path requires a value}"
            shift 2
            ;;
        --no-rg)
            NO_RG=1
            shift
            ;;
        --bwrap-path)
            BWRAP_PATH="${2:?--bwrap-path requires a value}"
            shift 2
            ;;
        --build-bwrap)
            BUILD_BWRAP=1
            shift
            ;;
        --no-archive)
            NO_ARCHIVE=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "[package-release] unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

sha256_file() {
    local file="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$file" | awk '{print $1}'
    else
        echo "[package-release] neither sha256sum nor shasum found" >&2
        exit 1
    fi
}

SEMVER_RE='^v?([0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?)$'

resolve_release_version() {
    local repo_root="$1"
    local explicit="$2"
    if [[ -n "$explicit" ]]; then
        if [[ "$explicit" =~ $SEMVER_RE ]]; then
            VERSION="${BASH_REMATCH[1]}"
            VERSION_SOURCE="--version"
            return 0
        fi
        echo "[package-release] invalid semver version '$explicit' from --version" >&2
        exit 1
    fi

    local tag=""
    while IFS= read -r tag; do
        if [[ "$tag" =~ $SEMVER_RE ]]; then
            VERSION="${BASH_REMATCH[1]}"
            VERSION_SOURCE="git tag $tag"
            return 0
        fi
    done < <(git -C "$repo_root" tag --points-at HEAD --sort=-v:refname 2>/dev/null || true)

    local version_file="$repo_root/VERSION"
    if [[ -f "$version_file" ]]; then
        local raw=""
        raw="$(tr -d '[:space:]' <"$version_file")"
        if [[ "$raw" =~ $SEMVER_RE ]]; then
            VERSION="${BASH_REMATCH[1]}"
            VERSION_SOURCE="VERSION"
            return 0
        fi
        echo "[package-release] invalid semver version '$raw' in $version_file" >&2
        exit 1
    fi

    echo "[package-release] could not determine release version (pass --version, tag HEAD with vX.Y.Z, or create $version_file)" >&2
    exit 1
}

get_workspace_version() {
    local cargo_toml="$1"
    awk '
        /^\[workspace\.package\]/ { in_section = 1; next }
        /^\[/ { in_section = 0 }
        in_section && /^version[[:space:]]*=/ {
            gsub(/.*=[[:space:]]*"/, "")
            gsub(/".*/, "")
            print
            exit
        }
    ' "$cargo_toml"
}

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
CARGO_TOML="$REPO_ROOT/Cargo.toml"

VERSION=""
VERSION_SOURCE=""
resolve_release_version "$REPO_ROOT" "$VERSION_OVERRIDE"
export CODEX_APP_VERSION="$VERSION"

CODEX_VERSION="$(get_workspace_version "$CARGO_TOML")"
if [[ -z "$CODEX_VERSION" ]]; then
    echo "[package-release] could not read [workspace.package] version from $CARGO_TOML" >&2
    exit 1
fi

HOST_TRIPLE="$(rustc -vV | awk '/^host:/ {print $2}')"
EFFECTIVE_TARGET="${TARGET:-$HOST_TRIPLE}"

TARGET_ROOT="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
PROFILE_DIR="$PROFILE"
if [[ "$PROFILE_DIR" == "dev" ]]; then
    PROFILE_DIR="debug"
fi
if [[ -n "$TARGET" ]]; then
    CARGO_BIN_DIR="$TARGET_ROOT/$TARGET/$PROFILE_DIR"
else
    CARGO_BIN_DIR="$TARGET_ROOT/$PROFILE_DIR"
fi

IS_LINUX=0
if [[ "$EFFECTIVE_TARGET" == *"-linux-"* ]]; then
    IS_LINUX=1
fi

echo "[package-release] version=$VERSION ($VERSION_SOURCE) codexVersion=$CODEX_VERSION target=$EFFECTIVE_TARGET profile=$PROFILE"

CARGO_BUILD_ARGS=(build --profile "$PROFILE")
if [[ -n "$TARGET" ]]; then
    CARGO_BUILD_ARGS+=(--target "$TARGET")
fi

BUNDLED_BWRAP_SRC=""
if [[ "$BUILD_BWRAP" -eq 1 ]]; then
    if [[ "$IS_LINUX" -ne 1 ]]; then
        echo "[package-release] --build-bwrap is only applicable to Linux targets (got $EFFECTIVE_TARGET)" >&2
        exit 1
    fi
    if [[ "$SKIP_BUILD" -eq 0 ]]; then
        echo "[package-release] building codex-bwrap..."
        (cd "$REPO_ROOT" && cargo "${CARGO_BUILD_ARGS[@]}" -p codex-bwrap --bin bwrap)
    fi
    BUNDLED_BWRAP_SRC="$CARGO_BIN_DIR/bwrap"
    if [[ ! -f "$BUNDLED_BWRAP_SRC" ]]; then
        echo "[package-release] built bwrap binary not found: $BUNDLED_BWRAP_SRC" >&2
        exit 1
    fi
    BWRAP_SHA256="$(sha256_file "$BUNDLED_BWRAP_SRC")"
    export CODEX_BWRAP_SHA256="$BWRAP_SHA256"
    echo "[package-release] CODEX_BWRAP_SHA256=$CODEX_BWRAP_SHA256"
elif [[ -n "$BWRAP_PATH" ]]; then
    if [[ ! -f "$BWRAP_PATH" ]]; then
        echo "[package-release] specified --bwrap-path does not exist: $BWRAP_PATH" >&2
        exit 1
    fi
    BUNDLED_BWRAP_SRC="$BWRAP_PATH"
fi

if [[ "$SKIP_BUILD" -eq 0 ]]; then
    echo "[package-release] running: cargo ${CARGO_BUILD_ARGS[*]} -p codex-cli --bin codex"
    (cd "$REPO_ROOT" && cargo "${CARGO_BUILD_ARGS[@]}" -p codex-cli --bin codex)
fi

CODEX_BIN="$CARGO_BIN_DIR/codex"
if [[ ! -f "$CODEX_BIN" ]]; then
    echo "[package-release] required binary not found: $CODEX_BIN" >&2
    exit 1
fi

if [[ "$OUTPUT_DIR" == /* ]]; then
    RESOLVED_OUT_ROOT="$OUTPUT_DIR"
else
    RESOLVED_OUT_ROOT="$REPO_ROOT/$OUTPUT_DIR"
fi

PACKAGE_NAME="codex-$VERSION-$EFFECTIVE_TARGET"
STAGE_DIR="$RESOLVED_OUT_ROOT/$PACKAGE_NAME"
BIN_DIR="$STAGE_DIR/bin"
RESOURCES_DIR="$STAGE_DIR/codex-resources"
PATH_DIR="$STAGE_DIR/codex-path"

rm -rf "$STAGE_DIR"
mkdir -p "$BIN_DIR"

cp "$CODEX_BIN" "$BIN_DIR/codex"
chmod 0755 "$BIN_DIR/codex"

HAS_RESOURCES_DIR=0
if [[ -n "$BUNDLED_BWRAP_SRC" ]]; then
    mkdir -p "$RESOURCES_DIR"
    cp "$BUNDLED_BWRAP_SRC" "$RESOURCES_DIR/bwrap"
    chmod 0755 "$RESOURCES_DIR/bwrap"
    HAS_RESOURCES_DIR=1
    echo "[package-release] bundled bwrap: $BUNDLED_BWRAP_SRC -> codex-resources/bwrap"
fi

HAS_PATH_DIR=0
RESOLVED_RG=""
if [[ "$NO_RG" -eq 0 ]]; then
    if [[ -n "$RG_PATH" ]]; then
        if [[ ! -f "$RG_PATH" ]]; then
            echo "[package-release] specified --rg-path does not exist: $RG_PATH" >&2
            exit 1
        fi
        RESOLVED_RG="$RG_PATH"
    elif [[ "$EFFECTIVE_TARGET" == "$HOST_TRIPLE" ]] && command -v rg >/dev/null 2>&1; then
        RESOLVED_RG="$(command -v rg)"
    fi
fi

if [[ -n "$RESOLVED_RG" ]]; then
    mkdir -p "$PATH_DIR"
    cp "$RESOLVED_RG" "$PATH_DIR/rg"
    chmod 0755 "$PATH_DIR/rg"
    HAS_PATH_DIR=1
    echo "[package-release] bundled ripgrep: $RESOLVED_RG -> codex-path/rg"
elif [[ "$NO_RG" -eq 0 ]]; then
    echo "[package-release] warning: rg not found on PATH; codex-path/rg was not bundled (pass --rg-path to include it)." >&2
fi

for doc in LICENSE NOTICE; do
    if [[ -f "$REPO_ROOT/$doc" ]]; then
        cp "$REPO_ROOT/$doc" "$STAGE_DIR/$doc"
    fi
done

MODELS_JSON_SRC="$REPO_ROOT/crates/models-manager/models.json"
if [[ -f "$MODELS_JSON_SRC" ]]; then
    cp "$MODELS_JSON_SRC" "$STAGE_DIR/models.json"
    echo "[package-release] included default catalog: models.json (auto-loaded; override via CODEX_HOME/models.json)"
fi

MANIFEST_PATH="$STAGE_DIR/codex-package.json"
{
    printf '{\n'
    printf '  "layoutVersion": 1,\n'
    printf '  "version": "%s",\n' "$VERSION"
    printf '  "codexVersion": "%s",\n' "$CODEX_VERSION"
    printf '  "target": "%s",\n' "$EFFECTIVE_TARGET"
    printf '  "variant": "codex",\n'
    printf '  "entrypoint": "bin/codex"'
    if [[ "$HAS_RESOURCES_DIR" -eq 1 ]]; then
        printf ',\n  "resourcesDir": "codex-resources"'
    fi
    if [[ "$HAS_PATH_DIR" -eq 1 ]]; then
        printf ',\n  "pathDir": "codex-path"'
    fi
    printf '\n}\n'
} >"$MANIFEST_PATH"

if [[ "$EFFECTIVE_TARGET" == "$HOST_TRIPLE" ]]; then
    SMOKE_VER="$("$BIN_DIR/codex" --version)"
    echo "[package-release] smoke check passed: $SMOKE_VER"
    if [[ "$SMOKE_VER" != *"$VERSION"* ]]; then
        echo "[package-release] warning: staged binary version '$SMOKE_VER' does not contain package version '$VERSION'." >&2
    fi
fi

echo ""
echo "[package-release] staged layout: $STAGE_DIR"
(
    cd "$STAGE_DIR"
    find . -type f | sort | while IFS= read -r rel; do
        clean="${rel#./}"
        size_bytes="$(wc -c <"$rel" | tr -d ' ')"
        size_mb="$(awk -v b="$size_bytes" 'BEGIN { printf "%.2f", b / 1048576 }')"
        printf '  %-50s %8s MB\n' "$clean" "$size_mb"
    done
)

if [[ "$NO_ARCHIVE" -eq 0 ]]; then
    ARCHIVE_PATH="$RESOLVED_OUT_ROOT/$PACKAGE_NAME.tar.gz"
    SHA_PATH="$ARCHIVE_PATH.sha256"
    rm -f "$ARCHIVE_PATH" "$SHA_PATH"
    COPYFILE_DISABLE=1 tar -C "$RESOLVED_OUT_ROOT" -czf "$ARCHIVE_PATH" "$PACKAGE_NAME"
    ARCHIVE_SHA="$(sha256_file "$ARCHIVE_PATH")"
    printf '%s  %s.tar.gz\n' "$ARCHIVE_SHA" "$PACKAGE_NAME" >"$SHA_PATH"
    ARCHIVE_BYTES="$(wc -c <"$ARCHIVE_PATH" | tr -d ' ')"
    ARCHIVE_MB="$(awk -v b="$ARCHIVE_BYTES" 'BEGIN { printf "%.2f", b / 1048576 }')"
    echo ""
    echo "[package-release] archive: $ARCHIVE_PATH (${ARCHIVE_MB} MB)"
    echo "[package-release] sha256:  $ARCHIVE_SHA"
fi
