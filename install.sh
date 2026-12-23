#!/bin/sh
# lsw installer — downloads the latest release binary to ~/.local/bin
#
#   curl -fsSL https://raw.githubusercontent.com/apilot/lsw/main/install.sh | sh
#
# Override the destination:  curl ... | LSW_PREFIX=/usr/local/bin sh
set -eu

REPO="apilot/lsw"

# Prebuilt binaries exist for Linux only — refuse BEFORE any network access
# (a macOS run would otherwise download a linux binary it cannot execute).
case "$(uname -s)" in
  Linux) ;;
  *)
    echo "lsw installer: prebuilt binaries are Linux-only (you have $(uname -s))." >&2
    echo "Install from source instead:" >&2
    echo "  cargo install --git https://github.com/$REPO" >&2
    exit 1
    ;;
esac

case "$(uname -m)" in
  x86_64) ARCH=x86_64 ;;
  aarch64|arm64) ARCH=aarch64 ;;
  *)
    echo "lsw installer: no prebuilt binary for $(uname -m)." >&2
    echo "Install from source instead:" >&2
    echo "  cargo install --git https://github.com/$REPO" >&2
    exit 1
    ;;
esac

command -v curl >/dev/null || { echo "curl is required" >&2; exit 1; }

LATEST=$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" |
  sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p')
[ -n "$LATEST" ] || { echo "failed to resolve the latest release" >&2; exit 1; }

ASSET="lsw-$LATEST-$ARCH-linux.tar.gz"
BASE="https://github.com/$REPO/releases/download/$LATEST"

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

echo "lsw installer: downloading $ASSET"
curl -fsSL "$BASE/$ASSET" -o "$TMP/$ASSET"
curl -fsSL "$BASE/$ASSET.sha256" -o "$TMP/$ASSET.sha256"
(cd "$TMP" && sha256sum -c "$ASSET.sha256" >/dev/null)

tar xzf "$TMP/$ASSET" -C "$TMP"

# Layout tolerance: releases are flat (lsw at archive root), but a CDN may
# serve a stale copy where the binary sits inside a versioned directory.
if [ ! -f "$TMP/lsw" ]; then
  for nested in "$TMP"/*/lsw; do
    [ -f "$nested" ] && mv "$nested" "$TMP/lsw" && break
  done
fi

# Smoke-test the downloaded binary BEFORE replacing the installed one: a
# corrupt or foreign download must never clobber a working lsw. No error
# masking — failure aborts with the old binary untouched.
"$TMP/lsw" --version || {
  echo "lsw installer: downloaded binary failed '--version'; aborting, the existing installation is unchanged." >&2
  exit 1
}

DEST="${LSW_PREFIX:-$HOME/.local/bin}"
mkdir -p "$DEST"
install -m 755 "$TMP/lsw" "$DEST/lsw"

echo "installed: $DEST/lsw"
case ":$PATH:" in
  *":$DEST:"*) ;;
  *) echo "note: add $DEST to your PATH to run 'lsw'" ;;
esac

# Another lsw earlier in PATH would shadow the fresh one.
SHADOW=$(command -v lsw 2>/dev/null || true)
if [ -n "$SHADOW" ] && [ "$SHADOW" != "$DEST/lsw" ]; then
  echo "note: an existing lsw was found at $SHADOW — it may shadow this one."
  echo "      Reinstall it from source or remove it, then run 'rehash' (zsh)."
fi
