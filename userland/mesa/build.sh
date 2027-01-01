#!/bin/sh
# Builds Mesa for DerpOS on an Alpine Linux system (`derptool mesa`): x86_64, musl, LLVM linked into the drivers.
#   sh build.sh <work directory> <output directory>
# Wayland windows: SDL3 and Weston clients (pinned by SHA-256) that draw with Mesa.
# Output: mesa.img, a GPT disk with one ext4 volume that holds everything a program needs (loader, libraries, the
# drivers lavapipe, venus, llvmpipe and virgl, and the test programs), and manifest.txt. The Mesa source is pinned by
# its SHA-256; the toolchain and the libraries linked in come from the signed packages of one Alpine release.
set -e
MESA=26.3.3
SHA256=36d5dd6f96244ceb3ab27e93cd20da63c8c57800151d032955d4d7adc81df025
# The command generator of the venus driver, which Mesa fetches as a subproject; pinned by its commit.
VENUS=v1.1.3
VENUS_COMMIT=ca19b6358d7cc491bc3e4de76f04c6700876a8fa
ALPINE=v3.25
# Programs with a window for the desktop's Wayland server: SDL3 with its test programs, and Weston's EGL clients.
SDL=3.4.22
SDL_SHA256=60311d7eb782ba4db8dcf29c01c25e04071973a464a31dd96016dcdbe3ec9427
WESTON=14.0.2
WESTON_SHA256=b47216b3530da76d02a3a1acbf1846a9cd41d24caa86448f9c46f78f20b6e0ac
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1" "$2"
work=$(cd "$1" && pwd)
out=$(cd "$2" && pwd)
jobs=$(nproc)

packages="alpine-base build-base meson samurai python3 py3-mako py3-yaml py3-packaging bison flex glslang
llvm23-dev llvm23-static zlib-dev zlib-static zstd-dev zstd-static libxml2-dev libdrm-dev vulkan-loader vulkan-loader-dev
vulkan-headers libffi-dev linux-headers e2fsprogs sfdisk git
wayland-dev wayland-protocols libxkbcommon-dev cairo-dev cmake"

# The build system lives in a folder of the work disk, so that it is kept between runs.
root=$work/alpine-$ALPINE
repo=https://dl-cdn.alpinelinux.org/alpine/$ALPINE
mkdir -p "$root/etc/apk/keys" "$root/proc" "$root/dev" "$root/sys"
cp /etc/apk/keys/* "$root/etc/apk/keys/"
printf '%s/main\n%s/community\n' "$repo" "$repo" >"$root/etc/apk/repositories"
initdb=
[ -f "$root/lib/apk/db/installed" ] || initdb=--initdb
apk --root "$root" $initdb -U add -q $packages
cp /etc/resolv.conf "$root/etc/resolv.conf"
trap 'umount -l "$root/dev" "$root/proc" 2>/dev/null' EXIT
mountpoint -q "$root/proc" || mount -t proc proc "$root/proc"
mountpoint -q "$root/dev" || mount --rbind /dev "$root/dev"

tarball=$work/mesa-$MESA.tar.xz
[ -f "$tarball" ] || { wget -q -O "$tarball.part" "https://archive.mesa3d.org/mesa-$MESA.tar.xz" &&
    mv "$tarball.part" "$tarball"; }
echo "$SHA256  $tarball" | sha256sum -c - >/dev/null
[ -f "$root/src/mesa-$MESA/.unpacked" ] || {
    rm -rf "$root/src"
    mkdir -p "$root/src"
    tar -C "$root/src" -xf "$tarball"
    touch "$root/src/mesa-$MESA/.unpacked"
}
venus=$root/src/mesa-$MESA/subprojects/venus-protocol-${VENUS#v}
[ -f "$venus/meson.build" ] || chroot "$root" git -c advice.detachedHead=false clone -q --depth 1 --branch "$VENUS" \
    https://gitlab.freedesktop.org/virgl/venus-protocol.git "${venus#"$root"}"
[ "$(chroot "$root" git -C "${venus#"$root"}" rev-parse HEAD)" = "$VENUS_COMMIT" ]
fetch() { # file, url, SHA-256
    [ -f "$work/$1" ] || { wget -q -O "$work/$1.part" "$2" && mv "$work/$1.part" "$work/$1"; }
    echo "$3  $work/$1" | sha256sum -c - >/dev/null
}
fetch SDL3-$SDL.tar.gz https://github.com/libsdl-org/SDL/releases/download/release-$SDL/SDL3-$SDL.tar.gz $SDL_SHA256
fetch weston-$WESTON.tar.xz https://gitlab.freedesktop.org/wayland/weston/-/releases/$WESTON/downloads/weston-$WESTON.tar.xz \
    $WESTON_SHA256
[ -d "$root/src/SDL3-$SDL" ] || tar -C "$root/src" -xf "$work/SDL3-$SDL.tar.gz"
[ -d "$root/src/weston-$WESTON" ] || tar -C "$root/src" -xf "$work/weston-$WESTON.tar.xz"
mkdir -p "$root/src/test"
cp "$here"/*.c "$here"/*.comp "$here/inside.sh" "$root/src/test/"
chroot "$root" /bin/sh /src/test/inside.sh "$MESA" "$jobs" "$SDL" "$WESTON"

# The image: a GPT disk, partition 1 from 1 MiB on, filled with /dist.
rm -f "$root/mesa.img"
truncate -s 512M "$root/mesa.img"
printf 'label: gpt\nstart=2048, size=1044480, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4\n' |
    chroot "$root" sfdisk -q /mesa.img
chroot "$root" mke2fs -q -t ext4 -L DERPMESA -d /dist -E offset=1048576 /mesa.img 510M
mv "$root/mesa.img" "$out/mesa.img"
{
    echo "mesa $MESA sha256 $SHA256"
    echo "venus-protocol $VENUS commit $VENUS_COMMIT"
    echo "SDL $SDL sha256 $SDL_SHA256"
    echo "weston $WESTON sha256 $WESTON_SHA256"
    echo "alpine $ALPINE"
    apk --root "$root" info -v 2>/dev/null | grep -E '^(musl|llvm23-static|libdrm|zlib-static|zstd-static|vulkan-loader|libstdc\+\+|libgcc)-[0-9]' | sort
    (cd "$root/dist" && find . -type f | sort | xargs sha256sum)
} >"$out/manifest.txt"
