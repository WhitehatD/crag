#!/usr/bin/env sh
# crag installer — fetches the released binary for this machine.
#
#   curl -fsSL https://raw.githubusercontent.com/WhitehatD/crag/master/install.sh | sh
#
# Env:
#   CRAG_VERSION   pin a tag (default: the latest release). crag stays on it then,
#                  until `crag update on`; else it keeps itself up to date
#   CRAG_HOME      install root (default: ~/.crag; binary lands in $CRAG_HOME/bin)
#   CRAG_NO_INIT   set to install the binary only, without running `crag init`
#   CRAG_RELEASES  where releases are fetched from, for a mirror laid out as
#                  GitHub lays them out (default: this repository's releases).
#                  crag looks for updates there too
#
# POSIX sh, not bash, and only what a bare system has: this runs on whatever a
# stranger's machine is, from a server to a phone.

set -eu

REPO="WhitehatD/crag"
RELEASES="${CRAG_RELEASES:-https://github.com/$REPO/releases}"

say()  { printf '  %s\n' "$*"; }
die()  { printf 'error: %s\n' "$*" >&2; exit 1; }

[ -n "${CRAG_HOME:-}${HOME:-}" ] || die "there is no HOME: set CRAG_HOME to the folder crag goes in"
CRAG_HOME="${CRAG_HOME:-${HOME:-}/.crag}"
BIN_DIR="$CRAG_HOME/bin"

need() {
    command -v "$1" >/dev/null 2>&1 || die "$1 is required but not installed"
}
need uname
need tar

# curl, wget or FreeBSD's fetch, whichever is here.
if command -v curl >/dev/null 2>&1; then
    get() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
    get() { wget -qO "$2" "$1"; }
elif command -v fetch >/dev/null 2>&1; then
    get() { fetch -qo "$2" "$1"; }
else
    die "neither curl nor wget is available"
fi

if command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
elif command -v sha256 >/dev/null 2>&1; then
    sha256() { command sha256 -q "$1"; }
else
    die "sha256sum, shasum or sha256 is needed to verify the download"
fi

# ── Which build is this machine's ────────────────────────────────────────
# Only the targets the release workflow actually builds are named here. A
# machine we do not ship for is told so plainly and pointed at `cargo
# install` — better than resolving to an asset URL that 404s and reading as
# a network problem.
#
# On Linux it is one static file for every distribution, so which one this is,
# and which C library it has, is never asked. `also` is the name the same
# program goes by in releases that have no build under the first.
os="$(uname -s)"
arch="$(uname -m)"
# A shell run through Rosetta says x86_64 on an Apple processor.
if [ "$os-$arch" = "Darwin-x86_64" ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then
    arch="arm64"
fi
also=""
case "$os-$arch" in
    Linux-x86_64|Linux-amd64)
        target="x86_64-unknown-linux-musl"
        also="x86_64-unknown-linux-gnu" ;;
    Linux-aarch64|Linux-arm64) target="aarch64-unknown-linux-musl" ;;
    Linux-armv7*|Linux-armv8l) target="armv7-unknown-linux-musleabihf" ;;
    Linux-riscv64)             target="riscv64gc-unknown-linux-musl" ;;
    Darwin-x86_64)             target="x86_64-apple-darwin" ;;
    Darwin-arm64|Darwin-aarch64) target="aarch64-apple-darwin" ;;
    FreeBSD-amd64|FreeBSD-x86_64) target="x86_64-unknown-freebsd" ;;
    MINGW*|MSYS*|CYGWIN*)
        die "this is Windows; in PowerShell run:
       irm https://raw.githubusercontent.com/$REPO/master/install.ps1 | iex" ;;
    *)
        die "unsupported platform: $os $arch
       build from source with: cargo install --git https://github.com/$REPO crag" ;;
esac

tmp="$(mktemp -d)"
# shellcheck disable=SC2064
trap "rm -rf '$tmp'" EXIT INT TERM

# ── Which version ────────────────────────────────────────────────────────
# The release's checksums.txt has one sha256sum line per asset, and so names
# both the version and what it was built for. The latest release is found by it
# too: GitHub's API answers an address only so many times an hour, and many
# machines share one.
if [ -n "${CRAG_VERSION:-}" ]; then
    sums="$RELEASES/download/$CRAG_VERSION/checksums.txt"
else
    sums="$RELEASES/latest/download/checksums.txt"
fi
get "$sums" "$tmp/checksums.txt" || die "could not download $sums"

asset=""
for name in $target $also; do
    asset="$(sed -n "s/^[0-9a-f]\{64\} [ *]\(crag-.*-$name\.tar\.gz\)\$/\1/p" "$tmp/checksums.txt" | head -n 1)"
    [ -z "$asset" ] || break
done
[ -n "$asset" ] || die "${CRAG_VERSION:-the latest release} was not built for $target
       set CRAG_VERSION to one that was, or build from source with:
       cargo install --git https://github.com/$REPO crag"
inside="${asset%.tar.gz}"
tag="${inside#crag-}"
tag="${tag%-"$name"}"

printf '\ncrag %s (%s)\n\n' "$tag" "$name"

say "downloading $asset"
get "$RELEASES/download/$tag/$asset" "$tmp/$asset" || die "download failed: $RELEASES/download/$tag/$asset"

# ── Verify before trusting ───────────────────────────────────────────────
# A download that cannot be checked is refused, not installed on trust.
expected="$(sed -n "s/^\([0-9a-f]\{64\}\) [ *]$asset\$/\1/p" "$tmp/checksums.txt" | head -n 1)"
actual="$(sha256 "$tmp/$asset")"
[ "$expected" = "$actual" ] || die "checksum mismatch for $asset
       expected $expected
       actual   $actual"
say "checksum ok"

# ── Install ──────────────────────────────────────────────────────────────
tar -xzf "$tmp/$asset" -C "$tmp"
[ -f "$tmp/$inside/crag" ] || die "archive did not contain the expected binary"

mkdir -p "$BIN_DIR"
# Replace via rename, never write-in-place: a running MCP bridge holds the old
# inode open, and overwriting the file it is executing is how you get a
# half-written binary on the next start.
cp "$tmp/$inside/crag" "$BIN_DIR/crag.new"
chmod 755 "$BIN_DIR/crag.new"
mv -f "$BIN_DIR/crag.new" "$BIN_DIR/crag"

version="$("$BIN_DIR/crag" --version)" || die "$BIN_DIR/crag does not run on this machine"
say "installed $BIN_DIR/crag"
printf '\n%s\n\n' "$version"
# It keeps what this script was told, a version or a mirror, for `crag update`. One from before
# there were updates does not know the word.
"$BIN_DIR/crag" update --installed >/dev/null 2>&1 || :

# On PATH for every new shell: one line in each profile this user has. The one
# their own shell reads is made when it is missing, as in a new home folder.
case ":${PATH:-}:" in
    *":$BIN_DIR:"*) ;;
    *)
        line="export PATH=\"$BIN_DIR:\$PATH\""
        case "${SHELL:-sh}" in
            *zsh)  own="${HOME:-}/.zshrc" ;;
            # A terminal on a Mac starts a login shell, which reads .profile.
            *bash) if [ "$os" = Darwin ]; then own="${HOME:-}/.profile"; else own="${HOME:-}/.bashrc"; fi ;;
            *fish) own="" ;;
            *)     own="${HOME:-}/.profile" ;;
        esac
        [ -n "${HOME:-}" ] || own=""
        for rc in "${HOME:-}/.profile" "${HOME:-}/.bashrc" "${HOME:-}/.zshrc"; do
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

# Set everything up: the memory, and every agent found. Agents are set up in
# the home folder, so with none there is nothing to do.
if [ -z "${CRAG_NO_INIT:-}" ] && [ -n "${HOME:-}" ]; then
    echo
    # Piped from curl, this script's stdin is the script itself: a person at
    # a terminal is asked through it; an agent with no terminal gets what to
    # ask the person, and the command for each answer, at the end of what init
    # prints.
    if [ -t 1 ] && { : </dev/tty; } 2>/dev/null; then
        "$BIN_DIR/crag" init </dev/tty
    else
        "$BIN_DIR/crag" init
    fi
fi
