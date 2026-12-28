#!/usr/bin/env bash
# Register PrismDock desktop entry and multi-size hicolor icons for the current Linux user.
# Works both from a source checkout (after `cargo build --release`) and from an extracted release tarball.
set -euo pipefail

CREATE_DESKTOP_SHORTCUT=0
BIN_PATH=""

usage() {
  cat <<'EOF'
Usage: install-linux-desktop.sh [--bin /path/to/prism-dock] [--desktop]

Options:
  --bin PATH   Explicit path to the prism-dock executable
  --desktop    Also place a trusted PrismDock shortcut on the user's Desktop
  -h, --help   Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin)
      BIN_PATH="${2:-}"
      shift 2
      ;;
    --desktop)
      CREATE_DESKTOP_SHORTCUT=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Detect layout: source repo (`packaging/install-linux-desktop.sh`) vs extracted tarball
if [[ -f "$SCRIPT_DIR/../assets/logo.png" ]]; then
  ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
  DEFAULT_BIN="$ROOT_DIR/target/release/prism-dock"
  DESKTOP_TEMPLATE="$SCRIPT_DIR/prism-dock.desktop"
  ICON_512="$ROOT_DIR/assets/logo.png"
  ICON_256="$ROOT_DIR/assets/icon-256.png"
  ICON_128="$ROOT_DIR/src-tauri/icons/128x128.png"
  ICON_48="$ROOT_DIR/src-tauri/icons/48x48.png"
  ICON_32="$ROOT_DIR/src-tauri/icons/32x32.png"
else
  ROOT_DIR="$SCRIPT_DIR"
  DEFAULT_BIN="$ROOT_DIR/prism-dock"
  DESKTOP_TEMPLATE="$ROOT_DIR/prism-dock.desktop"
  ICON_512="$ROOT_DIR/prism-dock.png"
  ICON_256="$ROOT_DIR/icons/256x256.png"
  ICON_128="$ROOT_DIR/icons/128x128.png"
  ICON_48="$ROOT_DIR/icons/48x48.png"
  ICON_32="$ROOT_DIR/icons/32x32.png"
fi

if [[ -z "$BIN_PATH" ]]; then
  BIN_PATH="$DEFAULT_BIN"
fi

if [[ ! -x "$BIN_PATH" ]]; then
  echo "Error: executable not found or not executable: $BIN_PATH" >&2
  echo "Tip: pass --bin /path/to/prism-dock or run 'cargo build --release -p prism-dock' first." >&2
  exit 1
fi
BIN_PATH="$(readlink -f "$BIN_PATH")"

if [[ ! -f "$DESKTOP_TEMPLATE" ]]; then
  echo "Error: desktop template not found: $DESKTOP_TEMPLATE" >&2
  exit 1
fi

XDG_DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$XDG_DATA_HOME/applications"
HICOLOR_DIR="$XDG_DATA_HOME/icons/hicolor"
mkdir -p "$APP_DIR"

install_icon() {
  local size="$1"
  local src="$2"
  if [[ -f "$src" ]]; then
    mkdir -p "$HICOLOR_DIR/${size}x${size}/apps"
    cp -f "$src" "$HICOLOR_DIR/${size}x${size}/apps/prism-dock.png"
  fi
}

install_icon 512 "$ICON_512"
install_icon 256 "$ICON_256"
install_icon 128 "$ICON_128"
install_icon 48 "$ICON_48"
install_icon 32 "$ICON_32"

# Fallback if tarball only bundled a single 512px prism-dock.png
if [[ ! -f "$HICOLOR_DIR/256x256/apps/prism-dock.png" && -f "$ICON_512" ]]; then
  install_icon 256 "$ICON_512"
fi

# Quote Exec path safely per Desktop Entry spec if it contains spaces
ESCAPED_BIN="${BIN_PATH//\\/\\\\}"
ESCAPED_BIN="${ESCAPED_BIN//\"/\\\"}"
if [[ "$BIN_PATH" == *" "* ]]; then
  EXEC_LINE="Exec=\"$ESCAPED_BIN\""
else
  EXEC_LINE="Exec=$ESCAPED_BIN"
fi

TARGET_DESKTOP="$APP_DIR/prism-dock.desktop"
awk -v exec_line="$EXEC_LINE" '
  /^Exec=/ { print exec_line; next }
  { print }
' "$DESKTOP_TEMPLATE" > "$TARGET_DESKTOP"
chmod 644 "$TARGET_DESKTOP"

if [[ "$CREATE_DESKTOP_SHORTCUT" -eq 1 ]]; then
  DESKTOP_DIR=""
  if command -v xdg-user-dir >/dev/null 2>&1; then
    DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || true)"
  fi
  if [[ -z "$DESKTOP_DIR" || ! -d "$DESKTOP_DIR" ]]; then
    for candidate in "$HOME/Desktop" "$HOME/桌面"; do
      if [[ -d "$candidate" ]]; then
        DESKTOP_DIR="$candidate"
        break
      fi
    done
  fi
  if [[ -n "$DESKTOP_DIR" && -d "$DESKTOP_DIR" ]]; then
    SHORTCUT="$DESKTOP_DIR/PrismDock.desktop"
    cp -f "$TARGET_DESKTOP" "$SHORTCUT"
    chmod 755 "$SHORTCUT"
    if command -v gio >/dev/null 2>&1; then
      gio set "$SHORTCUT" metadata::trusted true 2>/dev/null || true
    fi
    echo "Desktop shortcut installed: $SHORTCUT"
  else
    echo "Warning: Desktop directory not found; skipped desktop shortcut." >&2
  fi
fi

# Refresh user icon cache (only if user hicolor has its own index.theme) & desktop database
if [[ -f "$HICOLOR_DIR/index.theme" ]] && command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -f -t "$HICOLOR_DIR" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
fi

echo "PrismDock Linux desktop integration installed:"
echo "  Binary:  $BIN_PATH"
echo "  Desktop: $TARGET_DESKTOP"
echo "  Icons:   $HICOLOR_DIR/{32,48,128,256,512}x*/apps/prism-dock.png"
