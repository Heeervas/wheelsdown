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

DEFAULT_VERSION="0.1.1"
VERSION="${WHEELSDOWN_VERSION:-$DEFAULT_VERSION}"
INSTALL_DIR="${WHEELSDOWN_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}"
BASE_URL="https://github.com/Heeervas/wheelsdown/releases/download/v${VERSION}"
WANT_WT_LAND=0

die() {
    printf 'wheelsdown install: %s\n' "$1" >&2
    exit 1
}

usage() {
    cat <<'USAGE'
Install a pinned wheelsdown release from GitHub (Linux, x86_64 or aarch64).

  sh install.sh [--wt-land]

Environment:
  WHEELSDOWN_VERSION      release to install (without the "v")
  WHEELSDOWN_INSTALL_DIR  target directory (default: $HOME/.local/bin)

--wt-land also creates a `wt-land` symlink so Worktrunk's `wt land` calls
wheelsdown. Worktrunk itself is not installed; see the README.
USAGE
}

for arg in "$@"; do
    case "$arg" in
        --wt-land) WANT_WT_LAND=1 ;;
        -h | --help)
            usage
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
STAGED=""
cleanup() {
    rm -rf "$WORK_DIR"
    if [ -n "$STAGED" ]; then
        rm -f "$STAGED"
    fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

printf 'Downloading wheelsdown %s for %s\n' "$VERSION" "$TARGET"
curl --proto '=https' --tlsv1.2 -fsSL -o "$WORK_DIR/$ARCHIVE" "$BASE_URL/$ARCHIVE" ||
    die "could not download $BASE_URL/$ARCHIVE"
curl --proto '=https' --tlsv1.2 -fsSL -o "$WORK_DIR/$ARCHIVE.sha256" "$BASE_URL/$ARCHIVE.sha256" ||
    die "could not download $BASE_URL/$ARCHIVE.sha256"

# Bind the checksum to the exact archive: the .sha256 file must be a single
# "<64 hex>  <name>" line naming $ARCHIVE, and we hash the archive ourselves.
SUM_FILE="$WORK_DIR/$ARCHIVE.sha256"
[ "$(awk 'END { print NR }' "$SUM_FILE")" -eq 1 ] || die "malformed checksum file for $ARCHIVE: refusing to install"
read -r EXPECTED_HASH EXPECTED_NAME EXTRA <"$SUM_FILE" || true
EXPECTED_NAME="${EXPECTED_NAME#\*}"
[ -z "${EXTRA:-}" ] || die "malformed checksum file for $ARCHIVE: refusing to install"
case "$EXPECTED_HASH" in
    *[!0-9a-fA-F]* | "") die "malformed checksum file for $ARCHIVE: refusing to install" ;;
esac
[ "${#EXPECTED_HASH}" -eq 64 ] || die "malformed checksum file for $ARCHIVE: refusing to install"
[ "$EXPECTED_NAME" = "$ARCHIVE" ] || die "checksum file names '$EXPECTED_NAME', expected '$ARCHIVE': refusing to install"
ACTUAL_HASH="$(sha256sum "$WORK_DIR/$ARCHIVE")" || die "could not hash $ARCHIVE"
ACTUAL_HASH="${ACTUAL_HASH%% *}"
EXPECTED_LOWER="$(printf '%s' "$EXPECTED_HASH" | tr 'A-F' 'a-f')"
if [ "$ACTUAL_HASH" != "$EXPECTED_LOWER" ]; then
    die "checksum mismatch for $ARCHIVE: refusing to install"
fi
printf 'Checksum verified\n'

tar -xzf "$WORK_DIR/$ARCHIVE" -C "$WORK_DIR" wheelsdown ||
    die "the archive does not contain a wheelsdown binary"

mkdir -p "$INSTALL_DIR"
[ ! -d "$INSTALL_DIR/wheelsdown" ] || die "$INSTALL_DIR/wheelsdown is a directory: refusing to replace it"
STAGED="$(mktemp "$INSTALL_DIR/.wheelsdown.XXXXXX")" || die "could not create a temporary file in $INSTALL_DIR"
cp "$WORK_DIR/wheelsdown" "$STAGED" || die "could not stage the binary in $INSTALL_DIR"
chmod 755 "$STAGED" || die "could not make the staged binary executable"
mv -f "$STAGED" "$INSTALL_DIR/wheelsdown" || die "could not move the binary into $INSTALL_DIR"
STAGED=""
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
