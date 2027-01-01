#!/bin/sh
# Builds unmodified Wayland programs for the desktop's regression test (`derptool wayland`), static with musl, for
# x86_64 and i386, on an Alpine Linux system:
#   sh build.sh <work directory> <output directory>
# weston-simple-shm, weston-stacking (popup menus), weston-dnd (drag and drop), weston-clickdot and
# weston-eventdemo (Weston, with cairo, pixman and libpng), lvgl-widgets (the widgets demo of the LVGL toolkit), wl-copy and wl-paste
# (wl-clipboard), with libwayland, libxkbcommon and libffi. Every source is pinned by its SHA-256; the compiler and the
# build tools come from the signed packages of one Alpine release. Output: wayland.img (a GPT disk with one ext4
# volume: 64/ and 32/ with the programs, bin/cat for wl-clipboard, their licences).
set -e
ALPINE=v3.25
sources="
https://github.com/libffi/libffi/releases/download/v3.5.2/libffi-3.5.2.tar.gz f3a3082a23b37c293a4fcd1053147b371f2ff91fa7ea1b2a52e335676bac82dc
https://gitlab.freedesktop.org/wayland/wayland/-/releases/1.24.0/downloads/wayland-1.24.0.tar.xz 82892487a01ad67b334eca83b54317a7c86a03a89cfadacfef5211f11a5d0536
https://gitlab.freedesktop.org/wayland/wayland-protocols/-/releases/1.45/downloads/wayland-protocols-1.45.tar.xz 4d2b2a9e3e099d017dc8107bf1c334d27bb87d9e4aff19a0c8d856d17cd41ef0
https://github.com/xkbcommon/libxkbcommon/archive/refs/tags/xkbcommon-1.11.0.tar.gz 78a6b14f16e9a55025978c252e53ce9e16a02bfdb929550b9a0db5af87db7e02
https://gitlab.freedesktop.org/wayland/weston/-/releases/14.0.2/downloads/weston-14.0.2.tar.xz b47216b3530da76d02a3a1acbf1846a9cd41d24caa86448f9c46f78f20b6e0ac
https://github.com/bugaevc/wl-clipboard/archive/refs/tags/v2.2.1.tar.gz 6eb8081207fb5581d1d82c4bcd9587205a31a3d47bea3ebeb7f41aa1143783eb
https://github.com/lvgl/lvgl/archive/refs/tags/v9.3.0.tar.gz 4933becfd3603b29158a5d04138139582836ef2bc17beb6c39dccda9cb0d32e7
https://cairographics.org/releases/pixman-0.46.4.tar.gz d09c44ebc3bd5bee7021c79f922fe8fb2fb57f7320f55e97ff9914d2346a591c
https://cairographics.org/releases/cairo-1.18.4.tar.xz 445ed8208a6e4823de1226a74ca319d3600e83f6369f99b14265006599c32ccb
https://download.sourceforge.net/libpng/libpng-1.6.50.tar.xz 4df396518620a7aa3651443e87d1b2862e4e88cad135a8b93423e01706232307
"
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1" "$2"
work=$(cd "$1" && pwd)
out=$(cd "$2" && pwd)
mkdir -p "$work/dl" "$work/dist/bin"

echo "$sources" | while read -r url sum; do
    [ -n "$url" ] || continue
    file=$work/dl/${url##*/}
    [ -f "$file" ] || { wget -q -O "$file.part" "$url" && mv "$file.part" "$file"; }
    echo "$sum  $file" | sha256sum -c - >/dev/null || { echo "error: wrong SHA-256 of $url"; exit 1; }
done

repo=https://dl-cdn.alpinelinux.org/alpine/$ALPINE
trap 'for m in "$work"/alpine-*/dev "$work"/alpine-*/proc; do umount -l "$m" 2>/dev/null || true; done' EXIT
for pair in x86_64:64 x86:32; do
    arch=${pair%:*} bits=${pair#*:}
    root=$work/alpine-$ALPINE-$arch
    mkdir -p "$root/etc/apk/keys" "$root/proc" "$root/dev"
    cp /etc/apk/keys/* "$root/etc/apk/keys/"
    printf '%s/main\n%s/community\n' "$repo" "$repo" >"$root/etc/apk/repositories"
    initdb=
    [ -f "$root/lib/apk/db/installed" ] || initdb=--initdb
    # the keys of both architectures come from alpine-keys
    apk --arch "$arch" --root "$root" $initdb --allow-untrusted -U add -q alpine-base alpine-keys
    apk --arch "$arch" --root "$root" -U add -q build-base meson samurai linux-headers pkgconf expat-dev \
        expat-static bison flex zlib-dev zlib-static python3
    cp /etc/resolv.conf "$root/etc/resolv.conf"
    mountpoint -q "$root/proc" || mount -t proc proc "$root/proc"
    mountpoint -q "$root/dev" || mount --rbind /dev "$root/dev"
    rm -rf "$root/src" "$root/dist"
    mkdir -p "$root/src" "$root/dist"
    for file in "$work"/dl/*; do tar -C "$root/src" -xf "$file"; done
    cp "$here"/inside.sh "$here"/cat.c "$here"/lvgl.c "$root/src/"
    chroot "$root" /bin/sh /src/inside.sh "$(nproc)"
    umount -l "$root/dev" "$root/proc"
    rm -rf "$work/dist/$bits"
    cp -r "$root/dist" "$work/dist/$bits"
done
cp "$work/dist/64/cat" "$work/dist/bin/cat"
mkdir -p "$work/dist/usr/share"
rm -rf "$work/dist/usr/share/weston"
mv "$work/dist/64/weston-data" "$work/dist/usr/share/weston"
rm -rf "$work/dist/32/weston-data"

# a GPT disk, partition 1 from 1 MiB on, filled with the programs
apk add -q e2fsprogs sfdisk
rm -f "$work/wayland.img"
truncate -s 96M "$work/wayland.img"
printf 'label: gpt\nstart=2048, size=192512, type=0FC63DAF-8483-4772-8E79-3D69D8477DE4\n' |
    sfdisk -q "$work/wayland.img"
mkfs.ext4 -q -E offset=1048576 -d "$work/dist" "$work/wayland.img" 96256k
cp "$work/wayland.img" "$out/"
(cd "$work/dist" && find . -type f | sort) >"$out/manifest.txt"
