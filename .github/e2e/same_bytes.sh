#!/bin/sh
# crag-find gives the same bytes on every processor: its golden test, on this
# one, on an x86-64 without AVX2, and on ARM64, ARMv7 and RISC-V. The others are
# emulated, so this says nothing about speed. Also that it builds for wasm.
#
# On Debian or Ubuntu, with rustup:
#   sudo apt-get install -y qemu-user libc6-dev-arm64-cross libc6-dev-armhf-cross \
#     libc6-dev-riscv64-cross gcc-aarch64-linux-gnu gcc-arm-linux-gnueabihf gcc-riscv64-linux-gnu
#   .github/e2e/same_bytes.sh
set -eu

golden() { # target, cross prefix, emulator
    name=$(echo "$1" | tr 'a-z-' 'A-Z_')
    echo "== $1, $3"
    rustup target add "$1" >/dev/null 2>&1
    env "CARGO_TARGET_${name}_LINKER=$2gcc" "CARGO_TARGET_${name}_RUNNER=$3" \
        cargo test -p crag-find --release --locked --test golden --test golden_pages --target "$1"
}

golden x86_64-unknown-linux-gnu "" env
golden x86_64-unknown-linux-gnu "" "qemu-x86_64 -cpu Westmere"
golden aarch64-unknown-linux-gnu aarch64-linux-gnu- "qemu-aarch64 -L /usr/aarch64-linux-gnu"
golden armv7-unknown-linux-gnueabihf arm-linux-gnueabihf- "qemu-arm -L /usr/arm-linux-gnueabihf"
golden riscv64gc-unknown-linux-gnu riscv64-linux-gnu- "qemu-riscv64 -L /usr/riscv64-linux-gnu"

rustup target add wasm32-unknown-unknown >/dev/null 2>&1
cargo build -p crag-find --release --locked --target wasm32-unknown-unknown
echo "the same bytes everywhere"
