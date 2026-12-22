#!/usr/bin/env sh
# crag installer — fetches the released binary for this machine.
#
#   curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh
#
# Env:
#   CRAG_VERSION  pin a tag (default: the latest release)
#   CRAG_HOME     install root (default: ~/.crag; binary lands in $CRAG_HOME/bin)
#   CRAG_NO_INIT  set to install the binary only, without running `crag init`
#
# POSIX sh, not bash: this runs on whatever a stranger's machine has.

set -eu

REPO="WhitehatD/crag"
CRAG_HOME="${CRAG_HOME:-$HOME/.crag}"
BIN_DIR="$CRAG_HOME/bin"

say()  { printf '  %s\n' "$*"; }
die()  { printf 'error: %s\n' "$*" >&2; exit 1; }

need() {
    command -v "$1" >/dev/null 2>&1 || die "$1 is required but not installed"
}
need uname
need tar

# curl or wget, whichever is here.
if command -v curl >/dev/null 2>&1; then
    fetch()      { curl -fsSL "$1" -o "$2"; }
    fetch_out()  { curl -fsSL "$1"; }
elif command -v wget >/dev/null 2>&1; then
    fetch()      { wget -qO "$2" "$1"; }
    fetch_out()  { wget -qO- "$1"; }
else
    die "neither curl nor wget is available"
fi

# ── Which build is this machine's ────────────────────────────────────────
# Only the targets the release workflow actually builds are named here. A
# machine we do not ship for is told so plainly and pointed at `cargo
# install` — better than resolving to an asset URL that 404s and reading as
# a network problem.
os="$(uname -s)"
arch="$(uname -m)"
case "$os-$arch" in
    Linux-x86_64)              target="x86_64-unknown-linux-gnu" ;;
    Darwin-x86_64)             target="x86_64-apple-darwin" ;;
    Darwin-arm64|Darwin-aarch64) target="aarch64-apple-darwin" ;;
    Linux-aarch64|Linux-arm64)
        die "no prebuilt binary for linux/arm64 yet — build from source with:
       cargo install --git https://github.com/$REPO crag" ;;
    *)
        die "unsupported platform: $os $arch
       build from source with: cargo install --git https://github.com/$REPO crag" ;;
esac

# ── Which version ────────────────────────────────────────────────────────
if [ -n "${CRAG_VERSION:-}" ]; then
    tag="$CRAG_VERSION"
else
    tag="$(fetch_out "https://api.github.com/repos/$REPO/releases/latest" \
        | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n 1)"
    [ -n "$tag" ] || die "could not determine the latest release tag — set CRAG_VERSION to pin one"
fi

asset="crag-$tag-$target.tar.gz"
base="https://github.com/$REPO/releases/download/$tag"

printf '\ncrag %s (%s)\n\n' "$tag" "$target"

tmp="$(mktemp -d)"
# shellcheck disable=SC2064
trap "rm -rf '$tmp'" EXIT INT TERM

say "downloading $asset"
fetch "$base/$asset" "$tmp/$asset" || die "download failed: $base/$asset"

# ── Verify before trusting ───────────────────────────────────────────────
# The release's checksums.txt has one sha256sum line per asset. A download
# that cannot be checked is refused, not installed on trust.
fetch "$base/checksums.txt" "$tmp/checksums.txt" || die "could not download $base/checksums.txt"
expected="$(sed -n "s/^\([0-9a-f]\{64\}\) [ *]$asset\$/\1/p" "$tmp/checksums.txt" | head -n 1)"
[ -n "$expected" ] || die "checksums.txt has no line for $asset"
if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$tmp/$asset" | cut -d' ' -f1)"
elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$tmp/$asset" | cut -d' ' -f1)"
else
    die "sha256sum or shasum is needed to verify the download"
fi
[ "$expected" = "$actual" ] || die "checksum mismatch for $asset
       expected $expected
       actual   $actual"
say "checksum ok"

# ── Install ──────────────────────────────────────────────────────────────
tar -xzf "$tmp/$asset" -C "$tmp"
extracted="$tmp/crag-$tag-$target/crag"
[ -f "$extracted" ] || die "archive did not contain the expected binary"

mkdir -p "$BIN_DIR"
# Replace via rename, never write-in-place: a running daemon or MCP bridge
# holds the old inode open, and overwriting the file it is executing is how
# you get a half-written binary on the next start.
install -m 755 "$extracted" "$BIN_DIR/crag.new"
mv -f "$BIN_DIR/crag.new" "$BIN_DIR/crag"

say "installed $BIN_DIR/crag"
printf '\n%s\n\n' "$("$BIN_DIR/crag" --help 2>&1 | head -n 1)"

# On PATH for every new shell: one line in each profile this user has. The one
# their own shell reads is made when it is missing, as in a new home folder.
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *)
        line="export PATH=\"$BIN_DIR:\$PATH\""
        case "${SHELL:-sh}" in
            *zsh)  own="$HOME/.zshrc" ;;
            # A terminal on a Mac starts a login shell, which reads .profile.
            *bash) if [ "$os" = Darwin ]; then own="$HOME/.profile"; else own="$HOME/.bashrc"; fi ;;
            *fish) own="" ;;
            *)     own="$HOME/.profile" ;;
        esac
        for rc in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
            if [ -f "$rc" ] || [ "$rc" = "$own" ]; then
                grep -qsF "$BIN_DIR" "$rc" || printf '\n# crag\n%s\n' "$line" >> "$rc"
            fi
        done
        if [ -n "$own" ]; then
            say "added $BIN_DIR to PATH (new shells)"
        else
            say "to run crag by its name, type: fish_add_path $BIN_DIR"
        fi
        ;;
esac

# Set everything up: the memory, the background service, every agent found.
# CRAG_NO_INIT=1 installs the binary and stops there.
if [ -z "${CRAG_NO_INIT:-}" ]; then
    echo
    # Piped from curl, this script's stdin is the script itself: a person at
    # a terminal is asked through it; an agent with no terminal gets the
    # defaults init prints.
    if [ -t 1 ] && { : </dev/tty; } 2>/dev/null; then
        "$BIN_DIR/crag" init </dev/tty
    else
        "$BIN_DIR/crag" init
    fi
fi
