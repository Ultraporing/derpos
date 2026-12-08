#!/bin/sh
# Builds the Linux driver modules on a Linux system (the CI runner, or `derptool linuxvm`).
#   sh build.sh <work directory> <output directory>
# Needs clang, lld, llvm, make, flex, bison, bc, perl, xz and the libelf and OpenSSL headers.
# The kernel source is downloaded into the work directory once; its checksum is pinned here.
set -e
VERSION=6.18.67
SHA256=5101aecb9198c8153f6915b5f5186333b8e5f01b7f19ae465f39c14dc3a0a54c
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1" "$2"
work=$(cd "$1" && pwd)
out=$(cd "$2" && pwd)
tarball=$work/linux-$VERSION.tar.xz
source=$work/linux-$VERSION
[ -f "$tarball" ] || { wget -q -O "$tarball.part" "https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-$VERSION.tar.xz" && mv "$tarball.part" "$tarball"; }
echo "$SHA256  $tarball" | sha256sum -c - >/dev/null
[ -f "$source/.unpacked" ] || { rm -rf "$source"; tar -C "$work" -xf "$tarball"; touch "$source/.unpacked"; }
jobs=$(nproc)
cd "$source"
make -s LLVM=1 tinyconfig
cat "$here/config" >>.config
make -s LLVM=1 olddefconfig
# A line olddefconfig dropped would change what the module expects from DerpOS.
grep '^CONFIG_' "$here/config" | while read -r line; do
    grep -qx "$line" .config || { echo "not in .config: $line"; exit 1; }
done
make -s LLVM=1 -j"$jobs" modules_prepare
# our own modules: copies, so that the sources stay free of build output
rm -rf "$work/emul" "$work/probe"
cp -r "$here/emul" "$here/probe" "$work/"
cp "$here/derp.h" "$work/"
for module in emul probe; do
    make -s LLVM=1 -j"$jobs" M="$work/$module" KBUILD_MODPOST_WARN=1 modules
done
make -s LLVM=1 -j"$jobs" M=drivers/net/ethernet/intel/e1000 KBUILD_MODPOST_WARN=1 modules
make -s LLVM=1 -j"$jobs" M=drivers/net/ethernet/intel/e1000e KBUILD_MODPOST_WARN=1 modules
make -s LLVM=1 -j"$jobs" M=drivers/net/ethernet/intel/igc KBUILD_MODPOST_WARN=1 modules
make -s LLVM=1 -j"$jobs" M=drivers/net/ethernet/intel/igb KBUILD_MODPOST_WARN=1 modules
cp "$work/emul/emul.ko" "$work/probe/probe.ko" drivers/net/ethernet/intel/e1000/e1000.ko drivers/net/ethernet/intel/e1000e/e1000e.ko drivers/net/ethernet/intel/igc/igc.ko drivers/net/ethernet/intel/igb/igb.ko "$out/"
for module in "$out"/*.ko; do
    llvm-strip --strip-debug "$module"
    llvm-nm -u "$module" | awk '{print $2}' >"${module%.ko}.undefined"
    llvm-readelf -S -r "$module" >"${module%.ko}.elf"
    llvm-objdump -d "$module" >"${module%.ko}.asm"
done
cp .config "$out/linux.config"
