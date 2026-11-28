#!/usr/bin/env bash
set -euo pipefail

# Build and install `luma` from this local repository checkout (no unverified curl|sh).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
BIN_DIR="${HOME}/.local/bin"
SYSTEMD_DIR="${HOME}/.config/systemd/user"

if [[ ! -f "${REPO_ROOT}/Cargo.toml" ]]; then
  echo "Run this script from inside a cloned omarchy-luma repository." >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo is required to build from source (or download a verified release tarball from GitHub Releases)." >&2
  exit 1
fi

echo "Building luma release binary..."
cargo build --locked --release --manifest-path "${REPO_ROOT}/Cargo.toml"

mkdir -p "$BIN_DIR" "$SYSTEMD_DIR"
install -Dm755 "${REPO_ROOT}/target/release/luma" "${BIN_DIR}/luma"
install -Dm644 "${REPO_ROOT}/packaging/luma.service" "${SYSTEMD_DIR}/luma.service"

echo "Enabling systemd user service (luma.service)..."
systemctl --user daemon-reload
systemctl --user enable --now luma.service

echo ""
echo "Installed ${BIN_DIR}/luma and enabled luma.service."
echo "Next: add the Omarchy bar widget if you haven't already:"
echo "  omarchy plugin add https://github.com/frankieramirez/omarchy-luma.git --enable"
echo "Then click the bulb icon in your bar (or run 'luma setup') to pair your light."
