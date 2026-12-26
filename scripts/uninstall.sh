#!/bin/sh
# Safe-by-default Orbit CLI uninstaller.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/orbit-harness/orbit/main/scripts/uninstall.sh | sh
#   sh scripts/uninstall.sh [--prefix ~/.local/bin] [--purge] [--dry-run] [--yes]
set -eu

PREFIX="${ORBIT_PREFIX:-${HOME}/.local/bin}"
CONFIG_DIR="${ORBIT_CONFIG_DIR:-${HOME}/.config/orbit}"
CACHE_DIR="${ORBIT_CACHE_DIR:-${HOME}/.cache/orbit}"
PURGE=0
DRY_RUN=0
AUTO_YES=0

usage() {
  cat <<'EOF'
Orbit CLI uninstaller (preserves ~/.config/orbit & repo .orbit/ tasks by default)

Options:
  --prefix <dir>   Installed bin directory (default: ~/.local/bin)
  --purge          Also remove ~/.config/orbit/ (settings.json, repos.json, trust.json)
  --dry-run        Print planned removals without modifying files
  --yes            Skip interactive confirmation prompt
  -h, --help       Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --prefix)
      [ "$#" -ge 2 ] || { echo "error: --prefix requires a value" >&2; exit 2; }
      PREFIX="$2"
      shift 2
      ;;
    --purge)
      PURGE=1
      shift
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

# Prefer delegating to the installed `orbit uninstall` binary when available.
ORBIT_BIN=""
if [ -x "${PREFIX}/orbit" ]; then
  ORBIT_BIN="${PREFIX}/orbit"
elif command -v orbit >/dev/null 2>&1; then
  ORBIT_BIN="$(command -v orbit)"
fi

if [ -n "$ORBIT_BIN" ] && "$ORBIT_BIN" uninstall --help >/dev/null 2>&1; then
  set -- uninstall --bin-dir "$PREFIX" --format text
  [ "$PURGE" -eq 1 ] && set -- "$@" --purge
  [ "$DRY_RUN" -eq 1 ] && set -- "$@" --dry-run
  [ "$AUTO_YES" -eq 1 ] && set -- "$@" --yes
  if [ "$AUTO_YES" -eq 0 ] && [ "$DRY_RUN" -eq 0 ] && [ -t 1 ] && [ -r /dev/tty ]; then
    exec "$ORBIT_BIN" "$@" </dev/tty
  else
    exec "$ORBIT_BIN" "$@"
  fi
fi

# Fallback shell cleanup when the orbit binary is missing or broken.
if [ "$DRY_RUN" -eq 0 ] && [ "$AUTO_YES" -eq 0 ]; then
  if [ -t 1 ] && [ -r /dev/tty ]; then
    printf 'Uninstall Orbit from %s? [y/N]: ' "$PREFIX"
    read -r ans </dev/tty || ans=""
    case "$ans" in
      y|Y|yes|YES) ;;
      *) echo "Uninstall cancelled."; exit 0 ;;
    esac
  else
    echo "error: non-interactive uninstall requires --yes (or pass --dry-run)" >&2
    exit 2
  fi
fi

remove_path() {
  target="$1"
  if [ -e "$target" ]; then
    if [ "$DRY_RUN" -eq 1 ]; then
      echo "  [dry-run] would remove: $target"
    else
      rm -rf "$target"
      echo "  - removed: $target"
    fi
  fi
}

echo "Orbit uninstaller ($([ "$DRY_RUN" -eq 1 ] && echo dry-run || echo applying))"
remove_path "${PREFIX}/orbit"

for skill in create-task bind-task fork-task task-cleaner learn-from-target dream-reflect report-issue pre-pr-review task bind-role update-orbit; do
  remove_path "${HOME}/.agents/skills/${skill}"
  remove_path "${HOME}/.pi/agent/skills/${skill}"
  remove_path "${HOME}/.claude/skills/${skill}"
done
remove_path "${HOME}/.pi/agent/prompts/task.md"
remove_path "${CACHE_DIR}"

GLOBAL_AGENTS="${HOME}/.agents/AGENTS.md"
if [ -f "$GLOBAL_AGENTS" ] && grep -q '<!-- orbit:global-router:start -->' "$GLOBAL_AGENTS" 2>/dev/null; then
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "  [dry-run] would clean Orbit router block in: $GLOBAL_AGENTS"
  else
    TMP_AGENTS="${GLOBAL_AGENTS}.orbit-clean.$$"
    awk '
      /<!-- orbit:global-router:start -->/ { skip=1; next }
      /<!-- orbit:global-router:end -->/ { skip=0; next }
      !skip { print }
    ' "$GLOBAL_AGENTS" > "$TMP_AGENTS"
    if [ -s "$TMP_AGENTS" ] && grep -q '[^[:space:]]' "$TMP_AGENTS"; then
      mv "$TMP_AGENTS" "$GLOBAL_AGENTS"
      echo "  ~ cleaned Orbit router block: $GLOBAL_AGENTS"
    else
      rm -f "$TMP_AGENTS" "$GLOBAL_AGENTS"
      echo "  - removed empty: $GLOBAL_AGENTS"
    fi
  fi
fi

if [ "$PURGE" -eq 1 ]; then
  remove_path "${CONFIG_DIR}"
else
  remove_path "${CONFIG_DIR}/share"
  remove_path "${CONFIG_DIR}/tmux-popup.conf"
  echo "  = preserved config dir (pass --purge to delete): ${CONFIG_DIR}"
fi
echo "  Note: project-local .orbit/ task boards were not touched."
