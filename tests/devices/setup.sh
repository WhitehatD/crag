#!/bin/sh
# What run.py needs on a Debian or Ubuntu machine: Docker, QEMU for the other
# processors, and QEMU with a small kernel for the machine whose clock is wrong.
#   sudo tests/devices/setup.sh
#   sudo tests/devices/setup.sh freebsd     FreeBSD's image as well
set -eu

apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq qemu-user-static qemu-system-x86 openssh-client curl xz-utils >/dev/null
command -v docker >/dev/null || DEBIAN_FRONTEND=noninteractive apt-get install -y -qq docker.io >/dev/null

# A kernel, copied and not installed: this machine's own, or where it has none
# (a container) one made for virtual machines, out of its package.
to="${HOME:-/root}/.cache/crag-devices"
if [ ! -f "$to/vmlinuz" ]; then
    kernel=$(find /boot -name 'vmlinuz-*' 2>/dev/null | sort | tail -n 1)
    if [ -z "$kernel" ]; then
        package=$(apt-cache depends linux-image-cloud-amd64 | sed -n 's/^ *Depends: \(linux-image-.*\)/\1/p' | head -n 1)
        [ -n "$package" ] || { echo "no kernel in /boot, and no package to take one from" >&2; exit 1; }
        d=$(mktemp -d)
        trap 'rm -rf "$d"' EXIT
        chmod 755 "$d"
        (cd "$d" && apt-get download -qq "$package" 2>/dev/null && dpkg-deb -x ./*.deb x)
        kernel=$(find "$d/x/boot" -name 'vmlinuz-*' | head -n 1)
    fi
    mkdir -p "$to"
    install -m 644 "$kernel" "$to/vmlinuz"
fi
echo "ready, with a kernel in $to/vmlinuz"

if [ "${1:-}" = freebsd ] && [ ! -f "$to/freebsd.raw" ]; then
    name=FreeBSD-14.5-RELEASE-amd64-BASIC-CI-ufs.raw.xz
    curl -fsSL "https://download.freebsd.org/releases/CI-IMAGES/14.5-RELEASE/amd64/Latest/$name" -o "$to/$name"
    echo "d3797afea543f53faac72f0b35fdc5c00f7e898cc8058b828eca251885239917  $to/$name" | sha256sum -c - >/dev/null
    xz -dc "$to/$name" | dd of="$to/freebsd.raw.part" bs=1M conv=sparse status=none
    mv "$to/freebsd.raw.part" "$to/freebsd.raw"
    rm "$to/$name"
    echo "and FreeBSD in $to/freebsd.raw"
fi
