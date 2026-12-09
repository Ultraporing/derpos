#!/bin/sh
# Builds the Linux driver modules on a Linux system (the CI runner, or `derptool linuxvm`).
#   sh build.sh <work directory> <output directory>
# Needs clang, lld, llvm, make, flex, bison, bc, perl, xz and the libelf and OpenSSL headers.
# The kernel source is downloaded into the work directory once; its checksum is pinned here.
. "$(dirname "$0")/prepare.sh"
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
