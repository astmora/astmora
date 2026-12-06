#!/bin/sh
# Install the chat client as `astmora` in ~/.local/bin.
set -eu

BASE='__ASTMORA_BASE__'
URL="$BASE/install/astmora"
CHECKSUM_URL="$BASE/install/astmora.sha256"
DEST="${ASTMORA_INSTALL_DIR:-$HOME/.local/bin}"
TMP="$(mktemp "${TMPDIR:-/tmp}/astmora.XXXXXX")"

trap 'rm -f "$TMP"' EXIT HUP INT TERM

curl -fsSL "$URL" -o "$TMP"
EXPECTED="$(curl -fsSL "$CHECKSUM_URL" | tr -d '[:space:]')"
ACTUAL="$(sha256sum "$TMP" | awk '{print $1}')"
if [ "$ACTUAL" != "$EXPECTED" ]; then
  echo "安装包校验失败" >&2
  exit 1
fi

mkdir -p "$DEST"
install -m 755 "$TMP" "$DEST/astmora"
if [ -n "${XDG_CONFIG_HOME:-}" ]; then
  CONFIG="$XDG_CONFIG_HOME/astmora"
else
  CONFIG="$HOME/.config/astmora"
fi
mkdir -p "$CONFIG"
printf '%s\n' "$BASE" > "$CONFIG/base.txt"
echo "安装好了。执行 $DEST/astmora 就会连上，当前目录登记成客户端"
