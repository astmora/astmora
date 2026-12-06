#!/bin/sh
# Install the chat client as `astmora` in ~/.local/bin.
set -eu

dest="${HOME}/.local/bin"
from=""

while [ $# -gt 0 ]; do
  case "$1" in
    --from)
      from="${2:-}"
      shift 2
      ;;
    *)
      echo "未知参数 $1" >&2
      exit 1
      ;;
  esac
done

if [ -z "$from" ]; then
  echo "本机编译后执行：" >&2
  echo "  cargo build --release --manifest-path projects/astmora/clients/cli/Cargo.toml" >&2
  echo "  projects/astmora/clients/cli/install.sh --from projects/astmora/clients/cli/target/release/astmora" >&2
  exit 1
fi

mkdir -p "$dest"
install -m 755 "$from" "$dest/astmora"
echo "已安装 $dest/astmora"
