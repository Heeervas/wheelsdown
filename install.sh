#!/bin/sh
# Install a pinned wheelsdown release from GitHub (Linux, x86_64 or aarch64).
#
#   sh install.sh [--wt-land]
#
# Environment:
#   WHEELSDOWN_VERSION      release to install (default below, without the "v")
#   WHEELSDOWN_INSTALL_DIR  target directory (default: $HOME/.local/bin)
#
# --wt-land also creates a `wt-land` symlink so Worktrunk's `wt land` calls
# wheelsdown. Worktrunk itself is not installed; see the README for the
# recommended pinned version.
set -eu

DEFAULT_VERSION="0.1.0"
VERSION="${WHEELSDOWN_VERSION:-$DEFAULT_VERSION}"
INSTALL_DIR="${WHEELSDOWN_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}"
BASE_URL="https://github.com/Heeervas/wheelsdown/releases/download/v${VERSION}"
WANT_WT_LAND=0

die() {
    printf 'wheelsdown install: %s\n' "$1" >&2
    exit 1
}

for arg in "$@"; do
    case "$arg" in
        --wt-land) WANT_WT_LAND=1 ;;
        -h | --help)
            sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *) die "unknown argument: $arg (supported: --wt-land)" ;;
    esac
done

[ "$(uname -s)" = "Linux" ] || die "unsupported platform $(uname -s): wheelsdown v0.1 supports Linux only"

case "$(uname -m)" in
    x86_64 | amd64) TARGET="x86_64-unknown-linux-musl" ;;
    aarch64 | arm64) TARGET="aarch64-unknown-linux-musl" ;;
    *) die "unsupported architecture $(uname -m): supported are x86_64 and aarch64" ;;
esac

for tool in curl sha256sum tar; do
    command -v "$tool" >/dev/null 2>&1 || die "required tool not found: $tool"
done

ARCHIVE="wheelsdown-${TARGET}.tar.gz"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT INT TERM

printf 'Downloading wheelsdown %s for %s\n' "$VERSION" "$TARGET"
curl --proto '=https' --tlsv1.2 -fsSL -o "$WORK_DIR/$ARCHIVE" "$BASE_URL/$ARCHIVE" ||
    die "could not download $BASE_URL/$ARCHIVE"
curl --proto '=https' --tlsv1.2 -fsSL -o "$WORK_DIR/$ARCHIVE.sha256" "$BASE_URL/$ARCHIVE.sha256" ||
    die "could not download $BASE_URL/$ARCHIVE.sha256"

if ! (cd "$WORK_DIR" && sha256sum -c "$ARCHIVE.sha256" >/dev/null 2>&1); then
    die "checksum mismatch for $ARCHIVE: refusing to install"
fi
printf 'Checksum verified\n'

tar -xzf "$WORK_DIR/$ARCHIVE" -C "$WORK_DIR" wheelsdown ||
    die "the archive does not contain a wheelsdown binary"

mkdir -p "$INSTALL_DIR"
cp "$WORK_DIR/wheelsdown" "$INSTALL_DIR/wheelsdown.new"
chmod 755 "$INSTALL_DIR/wheelsdown.new"
mv -f "$INSTALL_DIR/wheelsdown.new" "$INSTALL_DIR/wheelsdown"
printf 'Installed %s/wheelsdown\n' "$INSTALL_DIR"

if [ "$WANT_WT_LAND" -eq 1 ]; then
    LINK="$INSTALL_DIR/wt-land"
    if [ -L "$LINK" ] && [ "$(readlink "$LINK")" = wheelsdown ]; then
        printf '%s already links to wheelsdown\n' "$LINK"
    elif [ -e "$LINK" ] || [ -L "$LINK" ]; then
        printf 'Not linking: %s exists and is not our wheelsdown link; move it away and rerun to add it.\n' "$LINK" >&2
    else
        ln -s wheelsdown "$LINK"
        printf 'Linked %s -> wheelsdown\n' "$LINK"
    fi
fi

case ":$PATH:" in
    *":$INSTALL_DIR:"*) ;;
    *) printf 'Note: %s is not on your PATH.\n' "$INSTALL_DIR" ;;
esac

cat <<'MSG'

Recommended companion (not installed by this script): Worktrunk, pinned to
v0.83.0, manages worktrees and gives you `wt land` through the wt-land link:
  cargo install --locked --version '=0.83.0' worktrunk
See the wheelsdown README for the installer-script alternative.
MSG
