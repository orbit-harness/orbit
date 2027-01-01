#!/bin/sh
# One-command Orbit CLI installer with fail-closed SHA256SUMS verification.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
#   ORBIT_VERSION=v0.3.7-rc.5 curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/install.sh | sh
#   sh scripts/install.sh [--version v0.3.7-rc.5] [--prefix ~/.local/bin] [--source-dir DIR] [--dry-run] [--no-setup] [--yes] [--force]
set -eu

REPO="${ORBIT_RELEASE_REPO:-orbit-harness/orbit}"
VERSION="${ORBIT_VERSION:-latest}"
PREFIX="${ORBIT_PREFIX:-${HOME}/.local/bin}"
CONFIG_DIR="${ORBIT_CONFIG_DIR:-${HOME}/.config/orbit}"
SOURCE_DIR=""
TARGET_OVERRIDE=""
DRY_RUN=0
NO_SETUP=0
AUTO_YES=0
FORCE=0
PRE="${ORBIT_PRE:-0}"

IS_TTY=0
if [ -t 1 ]; then
  IS_TTY=1
fi

USE_COLOR=0
if [ "$IS_TTY" -eq 1 ] && [ -z "${NO_COLOR:-}" ] && [ "${TERM:-}" != "dumb" ]; then
  USE_COLOR=1
fi

if [ "$USE_COLOR" -eq 1 ]; then
  C_ACCENT="$(printf '\033[1;36m')"
  C_DIM="$(printf '\033[2m')"
  C_OK="$(printf '\033[1;32m')"
  C_BADGE="$(printf '\033[1;30;42m')"
  C_RESET="$(printf '\033[0m')"
else
  C_ACCENT=""
  C_DIM=""
  C_OK=""
  C_BADGE=""
  C_RESET=""
fi

if [ -n "${ORBIT_ASCII:-}" ] && [ "${ORBIT_ASCII}" != "0" ]; then
  SYM_ORB="*"
  SYM_OK="OK"
else
  SYM_ORB="◉"
  SYM_OK="✓"
fi

step() {
  if [ "$IS_TTY" -eq 1 ]; then
    printf '%s%s%s %s\n' "$C_ACCENT" "$1" "$C_RESET" "$2"
  fi
}

usage() {
  cat <<'EOF'
Orbit CLI installer (verifies SHA256SUMS before installing)

Options:
  --version <tag>       Release tag to install (e.g. v0.3.6; default: latest)
  --prefix <dir>        Destination bin directory (default: ~/.local/bin)
  --source-dir <dir>    Install from a local staging dir containing archive + SHA256SUMS
  --target <triple>     Override detected Rust target triple
  --dry-run             Print resolved artifact and destination without writing files
  --no-setup            Only install the binary; skip interactive 'orbit install --global'
  --yes                 Run non-interactive 'orbit install --global --yes' after installing binary
  --force               Re-download binary and re-run setup even if this version is already installed
  -h, --help            Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] || { echo "error: --version requires a value" >&2; exit 2; }
      VERSION="$2"
      shift 2
      ;;
    --prefix)
      [ "$#" -ge 2 ] || { echo "error: --prefix requires a value" >&2; exit 2; }
      PREFIX="$2"
      shift 2
      ;;
    --source-dir)
      [ "$#" -ge 2 ] || { echo "error: --source-dir requires a value" >&2; exit 2; }
      SOURCE_DIR="$2"
      shift 2
      ;;
    --target)
      [ "$#" -ge 2 ] || { echo "error: --target requires a value" >&2; exit 2; }
      TARGET_OVERRIDE="$2"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --no-setup)
      NO_SETUP=1
      shift
      ;;
    --yes)
      AUTO_YES=1
      shift
      ;;
    --force)
      FORCE=1
      shift
      ;;
    --pre)
      PRE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

detect_target() {
  if [ -n "$TARGET_OVERRIDE" ]; then
    printf '%s\n' "$TARGET_OVERRIDE"
    return
  fi
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Linux)
      case "$arch" in
        x86_64|amd64) printf '%s\n' "x86_64-unknown-linux-musl" ;;
        aarch64|arm64) printf '%s\n' "aarch64-unknown-linux-musl" ;;
        *) echo "error: unsupported Linux architecture: $arch" >&2; exit 2 ;;
      esac
      ;;
    Darwin)
      case "$arch" in
        arm64|aarch64) printf '%s\n' "aarch64-apple-darwin" ;;
        x86_64) printf '%s\n' "x86_64-apple-darwin" ;;
        *) echo "error: unsupported macOS architecture: $arch" >&2; exit 2 ;;
      esac
      ;;
    *)
      echo "error: unsupported OS: $os (use scripts/install.ps1 on Windows)" >&2
      exit 2
      ;;
  esac
}

compute_sha256() {
  file="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$file" | awk '{print $1}'
  else
    echo "error: neither sha256sum nor shasum found; cannot verify SHA256SUMS" >&2
    exit 2
  fi
}

lookup_expected_sha256() {
  sums_file="$1"
  asset_name="$2"
  awk -v f="$asset_name" '
    {
      name = $2
      sub(/^\*/, "", name)
      if (name == f) { print $1; exit }
    }
  ' "$sums_file"
}

detect_installed_version() {
  bin_path="$1"
  if [ -x "$bin_path" ]; then
    ver_line="$("$bin_path" --version 2>/dev/null | head -n 1 || true)"
    case "$ver_line" in
      orbit\ *)
        printf '%s\n' "${ver_line#orbit }" | awk '{print $1}'
        return
        ;;
    esac
  fi
  printf '\n'
}

TARGET="$(detect_target)"

if [ -n "$SOURCE_DIR" ]; then
  if [ "$VERSION" = "latest" ]; then
    ASSET_PATH="$(find "$SOURCE_DIR" -maxdepth 1 -type f -name "orbit-*-${TARGET}.tar.gz" | sort | tail -n 1 || true)"
    if [ -z "$ASSET_PATH" ]; then
      echo "error: no archive matching orbit-*-${TARGET}.tar.gz in ${SOURCE_DIR}" >&2
      exit 2
    fi
    ASSET="$(basename "$ASSET_PATH")"
    VERSION="${ASSET#orbit-}"
    VERSION="${VERSION%-${TARGET}.tar.gz}"
  else
    ASSET="orbit-${VERSION}-${TARGET}.tar.gz"
    ASSET_PATH="${SOURCE_DIR}/${ASSET}"
  fi
  SUMS_SRC="${SOURCE_DIR}/SHA256SUMS"
  ARCHIVE_URL="file://${ASSET_PATH}"
  SUMS_URL="file://${SUMS_SRC}"
else
  if [ "$VERSION" = "latest" ]; then
    command -v curl >/dev/null 2>&1 || { echo "error: curl is required to download releases" >&2; exit 2; }
    if [ "$PRE" = "1" ] || [ "$PRE" = "true" ]; then
      RELEASES_JSON="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases?per_page=10" 2>/dev/null || true)"
      if command -v python3 >/dev/null 2>&1; then
        VERSION="$(printf '%s' "$RELEASES_JSON" | python3 -c 'import json,sys
try:
    items = json.load(sys.stdin)
    for r in items:
        if not r.get("draft") and r.get("tag_name"):
            print(r["tag_name"].strip())
            break
except Exception:
    pass' || true)"
      else
        VERSION="$(printf '%s\n' "$RELEASES_JSON" | awk '
          /"tag_name"[[:space:]]*:/ {
            line=$0; sub(/.*"tag_name"[[:space:]]*:[[:space:]]*"/, "", line); sub(/".*/, "", line); tag=line
          }
          /"draft"[[:space:]]*:[[:space:]]*false/ {
            if (tag != "") { print tag; exit }
          }
        ' || true)"
      fi
      if [ -z "$VERSION" ]; then
        echo "error: could not resolve latest pre-release tag for ${REPO}; pass --version <tag>" >&2
        exit 2
      fi
    else
      # Prefer the rate-limit-free GitHub /releases/latest redirect before falling back to the REST API.
      EFFECTIVE_URL="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" 2>/dev/null || true)"
      case "$EFFECTIVE_URL" in
        */releases/tag/*)
          VERSION="${EFFECTIVE_URL##*/releases/tag/}"
          ;;
        *)
          VERSION=""
          ;;
      esac
      if [ -z "$VERSION" ]; then
        VERSION="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
          | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"
      fi
      if [ -z "$VERSION" ]; then
        echo "error: could not resolve latest release tag for ${REPO}; pass --version <tag> (e.g. --version v0.3.6)" >&2
        exit 2
      fi
    fi
  fi
  ASSET="orbit-${VERSION}-${TARGET}.tar.gz"
  BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
  ARCHIVE_URL="${BASE_URL}/${ASSET}"
  SUMS_URL="${BASE_URL}/SHA256SUMS"
fi

DEST_BIN="${PREFIX}/orbit"
SETTINGS_FILE="${CONFIG_DIR}/settings.json"
HAS_CONFIG=0
if [ -f "$SETTINGS_FILE" ]; then
  HAS_CONFIG=1
fi
TARGET_VER_NO_V="${VERSION#v}"
INSTALLED_VER="$(detect_installed_version "$DEST_BIN")"

if [ "$DRY_RUN" -eq 1 ]; then
  echo "Orbit installer (dry-run)"
  echo "  target:   ${TARGET}"
  echo "  archive:  ${ARCHIVE_URL}"
  echo "  sums:     ${SUMS_URL}"
  echo "  dest:     ${DEST_BIN}"
  if [ -n "$INSTALLED_VER" ]; then
    echo "  existing: orbit ${INSTALLED_VER} (configured=$([ "$HAS_CONFIG" -eq 1 ] && echo yes || echo no))"
  fi
  exit 0
fi

# Smart existing-install scan: skip redundant re-download & wizard when the exact version is already installed.
if [ "$FORCE" -eq 0 ] && [ -n "$INSTALLED_VER" ] && [ "$INSTALLED_VER" = "$TARGET_VER_NO_V" ]; then
  if [ "$IS_TTY" -eq 1 ]; then
    printf '%s UP TO DATE %s %s%s Orbit v%s is already installed%s -> %s\n' \
      "$C_BADGE" "$C_RESET" "$C_OK" "$SYM_OK" "$INSTALLED_VER" "$C_RESET" "$DEST_BIN"
  else
    echo "Orbit v${INSTALLED_VER} is already installed -> ${DEST_BIN}"
  fi
  if [ "$NO_SETUP" -eq 0 ]; then
    if [ "$HAS_CONFIG" -eq 1 ]; then
      echo "Global setup already exists (${SETTINGS_FILE})."
      echo "  - Reconfigure language/skills/harnesses:  orbit install --global"
      echo "  - Upgrade when a newer release ships:     orbit update"
      echo "  - Force clean reinstall:                  re-run installer with --force"
    elif [ "$AUTO_YES" -eq 1 ]; then
      "$DEST_BIN" install --global --yes --format text
    elif [ "$IS_TTY" -eq 1 ] && [ -r /dev/tty ] && [ -w /dev/tty ]; then
      printf '\n'
      "$DEST_BIN" install --global --format text </dev/tty
    else
      echo "Next step: run '${DEST_BIN} install --global' to choose language, harnesses, skills, and TUI options."
    fi
  fi
  exit 0
fi

if [ "$IS_TTY" -eq 1 ]; then
  if [ -n "$INSTALLED_VER" ]; then
    printf '%s%s Orbit Installer%s %s(upgrading v%s -> %s · %s)%s\n' \
      "$C_ACCENT" "$SYM_ORB" "$C_RESET" "$C_DIM" "$INSTALLED_VER" "$VERSION" "$TARGET" "$C_RESET"
  else
    printf '%s%s Orbit Installer%s %s(%s · %s)%s\n' \
      "$C_ACCENT" "$SYM_ORB" "$C_RESET" "$C_DIM" "$VERSION" "$TARGET" "$C_RESET"
  fi
fi

TMP_WORK="$(mktemp -d "${TMPDIR:-/tmp}/orbit-install.XXXXXX")"
cleanup() {
  rm -rf "$TMP_WORK"
}
trap cleanup EXIT INT TERM

ARCHIVE_LOCAL="${TMP_WORK}/${ASSET}"
SUMS_LOCAL="${TMP_WORK}/SHA256SUMS"

if [ -n "$SOURCE_DIR" ]; then
  [ -f "$ASSET_PATH" ] || { echo "error: missing archive: $ASSET_PATH" >&2; exit 2; }
  [ -f "$SUMS_SRC" ] || { echo "error: missing SHA256SUMS: $SUMS_SRC" >&2; exit 3; }
  step "[1/3]" "Reading local archive ${ASSET}..."
  cp "$ASSET_PATH" "$ARCHIVE_LOCAL"
  cp "$SUMS_SRC" "$SUMS_LOCAL"
else
  command -v curl >/dev/null 2>&1 || { echo "error: curl is required to download releases" >&2; exit 2; }
  step "[1/3]" "Downloading ${ASSET}..."
  if [ "$IS_TTY" -eq 1 ]; then
    curl -fL --progress-bar -o "$ARCHIVE_LOCAL" "$ARCHIVE_URL"
  else
    curl -fsSL -o "$ARCHIVE_LOCAL" "$ARCHIVE_URL"
  fi
  curl -fsSL -o "$SUMS_LOCAL" "$SUMS_URL"
fi

step "[2/3]" "Verifying SHA256SUMS..."
EXPECTED_SHA="$(lookup_expected_sha256 "$SUMS_LOCAL" "$ASSET")"
if [ -z "$EXPECTED_SHA" ]; then
  echo "error: missing checksum entry for ${ASSET} in SHA256SUMS" >&2
  exit 3
fi

ACTUAL_SHA="$(compute_sha256 "$ARCHIVE_LOCAL")"
if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
  echo "error: checksum mismatch for ${ASSET}: expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}" >&2
  exit 3
fi

step "[3/3]" "Installing binary to ${DEST_BIN}..."
EXTRACT_DIR="${TMP_WORK}/extract"
mkdir -p "$EXTRACT_DIR"
tar -xzf "$ARCHIVE_LOCAL" -C "$EXTRACT_DIR"
[ -f "${EXTRACT_DIR}/orbit" ] || { echo "error: archive ${ASSET} missing 'orbit' binary" >&2; exit 2; }

mkdir -p "$PREFIX"
STAGE_BIN="${PREFIX}/.orbit.tmp.$$"
cp "${EXTRACT_DIR}/orbit" "$STAGE_BIN"
chmod 0755 "$STAGE_BIN"
mv -f "$STAGE_BIN" "$DEST_BIN"

if [ "$IS_TTY" -eq 1 ]; then
  printf '%s%s%s Installed orbit (%s, sha256=%s) -> %s\n' "$C_OK" "$SYM_OK" "$C_RESET" "$TARGET" "$ACTUAL_SHA" "$DEST_BIN"
else
  echo "Installed orbit (${TARGET}, sha256=${ACTUAL_SHA}) -> ${DEST_BIN}"
fi

case ":${PATH}:" in
  *":${PREFIX}:"*) ;;
  *)
    echo "Note: ${PREFIX} is not in your PATH yet. Add it with:"
    echo "  export PATH=\"${PREFIX}:\$PATH\""
    ;;
esac

if [ "$NO_SETUP" -eq 0 ]; then
  if [ "$AUTO_YES" -eq 1 ]; then
    "$DEST_BIN" install --global --yes --format text
  elif [ "$HAS_CONFIG" -eq 1 ] && [ "$FORCE" -eq 0 ]; then
    # Existing configuration found during upgrade: refresh skills & templates without forcing the 5-step wizard again.
    "$DEST_BIN" install --global --refresh --format text
  elif [ "$IS_TTY" -eq 1 ] && [ -r /dev/tty ] && [ -w /dev/tty ]; then
    printf '\n'
    "$DEST_BIN" install --global --format text </dev/tty
  else
    echo "Next step: run '${DEST_BIN} install --global' to choose language, harnesses, skills, and TUI options."
  fi
fi
