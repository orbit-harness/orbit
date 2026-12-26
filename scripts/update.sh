#!/bin/sh
# One-command Orbit CLI updater (delegates to `orbit update` with SHA256SUMS verification).
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/update.sh | sh
#   sh scripts/update.sh [--version v0.3.2] [--prefix ~/.local/bin] [--dry-run] [--yes]
set -eu

REPO="${ORBIT_RELEASE_REPO:-orbit-harness/orbit}"
VERSION="${ORBIT_VERSION:-latest}"
PREFIX="${ORBIT_PREFIX:-${HOME}/.local/bin}"
DRY_RUN=0
AUTO_YES=0

usage() {
  cat <<'EOF'
Orbit CLI updater (verifies SHA256SUMS and shows CHANGELOG delta)

Options:
  --version <tag>   Target release tag (default: latest)
  --prefix <dir>    Installed bin directory (default: ~/.local/bin)
  --dry-run         Verify checksums and show CHANGELOG delta without mutating files
  --yes             Apply verified update without prompting
  -h, --help        Show this help message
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
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --yes)
      AUTO_YES=1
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

ORBIT_BIN=""
if [ -x "${PREFIX}/orbit" ]; then
  ORBIT_BIN="${PREFIX}/orbit"
elif command -v orbit >/dev/null 2>&1; then
  ORBIT_BIN="$(command -v orbit)"
fi

if [ -n "$ORBIT_BIN" ]; then
  set -- update --repo "$REPO" --version "$VERSION" --bin-dir "$PREFIX" --format text
  [ "$DRY_RUN" -eq 1 ] && set -- "$@" --dry-run
  [ "$AUTO_YES" -eq 1 ] && set -- "$@" --yes
  if [ "$AUTO_YES" -eq 0 ] && [ "$DRY_RUN" -eq 0 ] && [ -t 1 ] && [ -r /dev/tty ]; then
    exec "$ORBIT_BIN" "$@" </dev/tty
  else
    exec "$ORBIT_BIN" "$@"
  fi
fi

# Fallback if Orbit is not yet installed: download via install.sh --no-setup.
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
if [ -x "${SCRIPT_DIR}/install.sh" ]; then
  set -- --version "$VERSION" --prefix "$PREFIX" --no-setup
  [ "$DRY_RUN" -eq 1 ] && set -- "$@" --dry-run
  exec sh "${SCRIPT_DIR}/install.sh" "$@"
fi
command -v curl >/dev/null 2>&1 || { echo "error: curl is required to update Orbit" >&2; exit 2; }
set -- --version "$VERSION" --prefix "$PREFIX" --no-setup
[ "$DRY_RUN" -eq 1 ] && set -- "$@" --dry-run
curl -fsSL "https://raw.githubusercontent.com/${REPO}/main/scripts/install.sh" | sh -s -- "$@"
