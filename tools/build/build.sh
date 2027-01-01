#!/bin/sh
# One crag program for one target, made the way a release makes it.
#
#   tools/build/build.sh x86_64-unknown-linux-musl
#   tools/build/build.sh x86_64-unknown-linux-musl small    for a very small device: without the
#                                                           server and the network that reads pages
#   tools/build/build.sh x86_64-unknown-linux-musl probe    what tests/devices uses crag with
#
# The last line it prints is the program's path. What it makes needs nothing
# installed where it runs: on Linux one static file for any distribution or
# none, on Windows one with the C runtime inside, on macOS and FreeBSD one that
# asks only for the system's own libraries.
#
# The Linux and FreeBSD programs are made on any one Linux machine, with zig as
# the C compiler and linker:
#   python3 -m pip install --require-hashes -r tools/build/requirements.txt
# The Windows and macOS ones are made on Windows and macOS. A Linux machine can
# make those too, to see that they build: macOS with zig, Windows with clang, lld
# and Microsoft's headers and libraries, which cargo-xwin fetches.
set -eu

target=${1:?usage: tools/build/build.sh <target> [small | probe]}
what=${2:-crag}
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

case "$target" in
*-windows-*) end=.exe ;;
*) end= ;;
esac

case "$(uname -s)-$target" in
Linux-*-linux-musl* | Linux-*-freebsd | Linux-*-darwin) build="cargo zigbuild" ;;
Linux-*-windows-* | Darwin-*-darwin | MINGW*-*-windows-* | MSYS*-*-windows-*) build="cargo build" ;;
*)
    echo "$target is not built on $(uname -s)" >&2
    exit 1
    ;;
esac

# Without this a Windows program asks for vcruntime140.dll, which a machine
# with no developer tools or a server image does not have. The rest of the C
# library, ucrtbase.dll, is part of every Windows that Rust's programs run on.
case "$target" in
*-windows-msvc) export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static -C link-arg=/NODEFAULTLIB:libucrt.lib -C link-arg=/DEFAULTLIB:ucrt.lib" ;;
esac

# What of SQLite crag never uses stays out: older full-text versions, geometry
# and whatever else would only make the download larger, 0.3 MB of it. The build of
# libsqlite3-sys turns all of it on. FTS5 stays: the indexes of an older ledger are
# read until it is moved over.
export LIBSQLITE3_FLAGS="-USQLITE_ENABLE_FTS3 -USQLITE_ENABLE_FTS3_PARENTHESIS -USQLITE_ENABLE_RTREE
-USQLITE_ENABLE_STAT4 -USQLITE_ENABLE_DBSTAT_VTAB -USQLITE_ENABLE_LOAD_EXTENSION -USQLITE_SOUNDEX
-DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_OMIT_DEPRECATED -DSQLITE_OMIT_SHARED_CACHE
-DSQLITE_OMIT_PROGRESS_CALLBACK -DSQLITE_OMIT_AUTHORIZATION -DSQLITE_OMIT_TRACE
-DSQLITE_DEFAULT_MEMSTATUS=0"
# And of zstd: the ways of packing that the level crag packs at does not take.
export CFLAGS="${CFLAGS:-} -DZSTD_EXCLUDE_DFAST_BLOCK_COMPRESSOR -DZSTD_EXCLUDE_GREEDY_BLOCK_COMPRESSOR
-DZSTD_EXCLUDE_BTLAZY2_BLOCK_COMPRESSOR -DZSTD_EXCLUDE_BTOPT_BLOCK_COMPRESSOR
-DZSTD_EXCLUDE_BTULTRA_BLOCK_COMPRESSOR"

case "$(uname -s)-$target" in
Linux-*-windows-msvc)
    cargo xwin cache xwin >&2
    sdk="${XDG_CACHE_HOME:-$HOME/.cache}/cargo-xwin/xwin"
    name=$(echo "$target" | tr - _)
    # clang's own headers first: Microsoft's name the vector instructions as
    # functions that only its own compiler knows.
    include="-isystem $(clang -print-resource-dir)/include -isystem $sdk/crt/include"
    for part in ucrt um shared; do include="$include -isystem $sdk/sdk/include/$part"; done
    export "CC_$name=clang" "AR_$name=llvm-lib" "CFLAGS_$name=$CFLAGS $include"
    export "CARGO_TARGET_$(echo "$name" | tr '[:lower:]' '[:upper:]')_LINKER=lld-link"
    for lib in crt/lib sdk/lib/um sdk/lib/ucrt; do
        RUSTFLAGS="$RUSTFLAGS -Lnative=$sdk/$lib/${target%%-*}"
    done
    ;;
esac

# What a test builds a program with is never in one of these.
unset CRAG_TEST_KEYS CRAG_TEST_VERSION CRAG_RELEASE_TARGET

rustup target add "$target" >&2
case "$what" in
# One program for everybody, with the server in it: a company runs what everybody
# else does. It knows what it was built for, and so keeps itself up to date (`crag update`)
# where an installer put it.
crag)
    export CRAG_RELEASE_TARGET="$target"
    $build --release --locked -p crag --target "$target" >&2
    ;;
small)
    $build --release --locked -p crag --no-default-features --target "$target" >&2
    what=crag
    ;;
probe) $build --release --locked --manifest-path tests/devices/probe/Cargo.toml --target-dir target --target "$target" >&2 ;;
*)
    echo "nothing here is called $what" >&2
    exit 1
    ;;
esac
# A linker on Linux leaves a Mac program the names of all its functions. Rust's own tool takes
# them out, and it finds its library only where it is told to look.
case "$(uname -s)-$target" in
Linux-*-darwin)
    LD_LIBRARY_PATH="$(rustc --print sysroot)/lib" "$(rustc --print target-libdir --target "$(rustc -vV | sed -n 's/^host: //p')")/../bin/rust-objcopy" --strip-all "target/$target/release/$what"
    ;;
esac
echo "target/$target/release/$what$end"
