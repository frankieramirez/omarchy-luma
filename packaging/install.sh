#!/usr/bin/env bash
set -euo pipefail

REPO="frankieramirez/omarchy-luma"
BIN_DIR="${HOME}/.local/bin"
SYSTEMD_DIR="${HOME}/.config/systemd/user"
ARCH="$(uname -m)"

case "$ARCH" in
  x86_64)  TARGET="x86_64-unknown-linux-gnu" ;;
  aarch64) TARGET="aarch64-unknown-linux-gnu" ;;
  *) echo "Unsupported architecture: $ARCH" >&2; exit 1 ;;
esac

mkdir -p "$BIN_DIR" "$SYSTEMD_DIR"

install_binary() {
  # If invoked inside a local checkout with Cargo, build locally or download release
  if [[ -f "./Cargo.toml" ]] && command -v cargo >/dev/null 2>&1; then
    echo "Building luma from local checkout..."
    cargo build --release
    install -Dm755 "./target/release/luma" "$BIN_DIR/luma"
    install -Dm644 "./packaging/luma.service" "$SYSTEMD_DIR/luma.service"
    return
  fi

  local url="https://github.com/${REPO}/releases/latest/download/luma-${TARGET}.tar.gz"
  echo "Downloading latest prebuilt luma binary (${TARGET})..."
  local tmp
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT

  if curl -fsSL "$url" -o "$tmp/luma.tar.gz"; then
    tar -xzf "$tmp/luma.tar.gz" -C "$tmp"
    install -Dm755 "$tmp/luma" "$BIN_DIR/luma"
  elif command -v cargo >/dev/null 2>&1; then
    echo "No prebuilt release found yet; building from source via cargo..."
    cargo install --git "https://github.com/${REPO}.git" --bin luma --root "${HOME}/.local"
  else
    echo "Failed to download release binary and cargo is not installed." >&2
    exit 1
  fi

  curl -fsSL "https://raw.githubusercontent.com/${REPO}/main/packaging/luma.service" \
    -o "$SYSTEMD_DIR/luma.service"
}

install_binary

echo "Enabling systemd user service (luma.service)..."
systemctl --user daemon-reload
systemctl --user enable --now luma.service

if command -v omarchy >/dev/null 2>&1; then
  if ! omarchy plugin list --json 2>/dev/null | grep -q "io.github.frankieramirez.luma"; then
    echo "Installing Omarchy bar plugin..."
    omarchy plugin add "https://github.com/${REPO}.git" --enable || true
  fi
fi

echo ""
echo "Luma installed! Click the bulb icon in your Omarchy bar or run:"
echo "  luma setup"
