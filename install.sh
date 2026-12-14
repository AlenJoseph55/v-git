#!/usr/bin/env bash
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "Building v-git (release binary)..."
if ! command -v cargo >/dev/null 2>&1; then
  if [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
  else
    echo "Error: Rust/Cargo not found. Install Rust from https://rustup.rs/ first."
    exit 1
  fi
fi

cargo build --release --manifest-path "$REPO_DIR/crates/vit-core/Cargo.toml"

BIN_SRC="$REPO_DIR/target/release/v-git"
INSTALL_DIR="${V_GIT_INSTALL_DIR:-$HOME/.local/bin}"
mkdir -p "$INSTALL_DIR"
TMP_DST="$INSTALL_DIR/.v-git.tmp.$$"
cp "$BIN_SRC" "$TMP_DST"
chmod +x "$TMP_DST"
mv -f "$TMP_DST" "$INSTALL_DIR/v-git"

echo ""
echo "Installed 'v-git' to $INSTALL_DIR/v-git"
if ! echo "$PATH" | tr ':' '\n' | grep -qx "$INSTALL_DIR"; then
  echo "Add this to your ~/.zshrc or ~/.bashrc:"
  echo "  export PATH=\"$INSTALL_DIR:\$PATH\""
fi
echo ""
echo "Run 'v-git --help' or 'v-git serve' inside any video project!"
