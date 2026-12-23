#!/bin/sh
# Installs the holdback binary for this machine.
#   curl -fsSL https://raw.githubusercontent.com/Daveyuwang/holdback/main/install.sh | sh
#   sh install.sh --uninstall
# HOLDBACK_VERSION picks a release tag (default: the latest release).
# HOLDBACK_INSTALL_DIR picks the folder (default: ~/.local/bin).
# HOLDBACK_ARCHIVE installs from an archive already on disk instead of downloading one.
set -eu
REPO="Daveyuwang/holdback"
DIR="${HOLDBACK_INSTALL_DIR:-$HOME/.local/bin}"

if [ "${1:-}" = "--uninstall" ]; then
  # Take out the client settings `holdback init` wrote and the background service first, so no client is left
  # sending requests to a proxy that is gone.
  if [ -x "$DIR/holdback" ]; then
    "$DIR/holdback" init --undo || echo "holdback init --undo failed; the client settings it names may still point at holdback" >&2
    "$DIR/holdback" service uninstall || true
  fi
  rm -f "$DIR/holdback"
  echo "removed $DIR/holdback"
  echo "left in place: the model in ~/.cache/holdback, saved values in ~/.local/state/holdback, your lists in ~/.config/holdback"
  exit 0
fi

case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  Linux-x86_64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
  *) echo "holdback has no prebuilt binary for $(uname -s) $(uname -m); build it from source with cargo" >&2; exit 1 ;;
esac
name="holdback-$target.tar.gz"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

if [ -n "${HOLDBACK_ARCHIVE:-}" ]; then
  cp "$HOLDBACK_ARCHIVE" "$tmp/$name"
  cp "$HOLDBACK_ARCHIVE.sha256" "$tmp/$name.sha256"
else
  base="https://github.com/$REPO/releases/latest/download"
  [ -z "${HOLDBACK_VERSION:-}" ] || base="https://github.com/$REPO/releases/download/$HOLDBACK_VERSION"
  curl -fsSL "$base/$name" -o "$tmp/$name"
  curl -fsSL "$base/$name.sha256" -o "$tmp/$name.sha256"
fi

want=$(cut -d' ' -f1 "$tmp/$name.sha256")
if command -v sha256sum >/dev/null 2>&1; then got=$(sha256sum "$tmp/$name" | cut -d' ' -f1); else got=$(shasum -a 256 "$tmp/$name" | cut -d' ' -f1); fi
[ "$want" = "$got" ] || { echo "checksum mismatch for $name; nothing was installed" >&2; exit 1; }

tar -xzf "$tmp/$name" -C "$tmp"
mkdir -p "$DIR"
install -m 755 "$tmp/holdback" "$DIR/holdback"
echo "installed $("$DIR/holdback" --version) to $DIR/holdback"

# A background service that runs this binary keeps running the one it started with until it restarts.
# HOLDBACK_NO_SERVICE_CTL=1 leaves the service manager alone, as `holdback service` does.
restart=
if [ "${HOLDBACK_NO_SERVICE_CTL:-}" != 1 ]; then
  label=io.github.daveyuwang.holdback
  if [ "$(uname -s)" = Darwin ]; then
    plist="$HOME/Library/LaunchAgents/$label.plist"
    if [ -f "$plist" ] && grep -qF "<string>$DIR/holdback</string>" "$plist" && launchctl print "gui/$(id -u)/$label" >/dev/null 2>&1; then
      restart="launchctl kickstart -k gui/$(id -u)/$label"
    fi
  else
    unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/holdback.service"
    if [ -f "$unit" ] && grep -qF "$DIR/holdback" "$unit" && systemctl --user is-active --quiet holdback.service 2>/dev/null; then
      restart="systemctl --user restart holdback.service"
    fi
  fi
fi
if [ -n "$restart" ]; then
  if $restart >/dev/null 2>&1; then
    echo "restarted the background service, which now runs this version"
  else
    echo "could not restart the background service, which still runs the version it started with: run   $restart" >&2
  fi
fi

case ":$PATH:" in
  *":$DIR:"*) ;;
  *) echo "add it to PATH: put   export PATH=\"$DIR:\$PATH\"   in your shell profile" ;;
esac
echo "next: holdback        see what your agents left open (holdback demo shows a made-up project)"
echo "      holdback init   keep private data out of what they send"
