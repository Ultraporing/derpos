#!/bin/sh
# Builds Mesa for DerpOS on an Alpine Linux system (`derptool mesa`): x86_64, musl, LLVM linked into the drivers.
#   sh build.sh <work directory> <output directory>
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
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1" "$2"
work=$(cd "$1" && pwd)
out=$(cd "$2" && pwd)
jobs=$(nproc)

packages="alpine-base build-base meson samurai python3 py3-mako py3-yaml py3-packaging bison flex glslang
llvm23-dev llvm23-static zlib-dev zlib-static zstd-dev zstd-static libxml2-dev libdrm-dev vulkan-loader vulkan-loader-dev
vulkan-headers libffi-dev linux-headers e2fsprogs sfdisk git"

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
mkdir -p "$root/src/test"
cp "$here"/*.c "$here"/*.comp "$here/inside.sh" "$root/src/test/"
chroot "$root" /bin/sh /src/test/inside.sh "$MESA" "$jobs"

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
    echo "alpine $ALPINE"
    apk --root "$root" info -v 2>/dev/null | grep -E '^(musl|llvm23-static|libdrm|zlib-static|zstd-static|vulkan-loader|libstdc\+\+|libgcc)-[0-9]' | sort
    (cd "$root/dist" && find . -type f | sort | xargs sha256sum)
} >"$out/manifest.txt"
