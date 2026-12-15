#!/bin/sh
# Builds the Linux driver modules on a Linux system (the CI runner, or `derptool linuxvm`).
#   sh build.sh <work directory> <output directory>
# Needs clang, lld, llvm, make, flex, bison, bc, perl, xz and the libelf and OpenSSL headers.
# The kernel source is downloaded into the work directory once; its checksum is pinned here.
. "$(dirname "$0")/prepare.sh"
# The modules call kernel functions that no kernel image provides here: the DerpOS emulation layer supplies them when a
# module is loaded. modpost warns about every one; the log only says how many, and shows everything else.
modules() {
    log="$work/modpost.log"
    status=0
    make -s LLVM=1 -j"$jobs" M="$1" KBUILD_MODPOST_WARN=1 modules 2>"$log" || status=$?
    awk '/Module.symvers is missing/ {skip=1; next} skip && /^[ \t]/ {next} {skip=0} !/undefined!$/ && !/suppressed [0-9]+ unresolved/ {print}' "$log"
    if grep -q 'undefined!' "$log"; then
        echo "$1: modpost warned about kernel symbols that the DerpOS emulation layer supplies at load time (expected)"
    fi
    return $status
}
for dir in e1000 e1000e igc igb; do
    modules "drivers/net/ethernet/intel/$dir" || exit 1
done
modules drivers/net/ethernet/realtek || exit 1
cp "$work/emul/emul.ko" "$work/probe/probe.ko" drivers/net/ethernet/intel/e1000/e1000.ko drivers/net/ethernet/intel/e1000e/e1000e.ko drivers/net/ethernet/intel/igc/igc.ko drivers/net/ethernet/intel/igb/igb.ko drivers/net/ethernet/realtek/r8169.ko "$out/"
for module in "$out"/*.ko; do
    llvm-strip --strip-debug "$module"
    llvm-nm -u "$module" | awk '{print $2}' >"${module%.ko}.undefined"
    llvm-readelf -S -r "$module" >"${module%.ko}.elf"
    llvm-objdump -d "$module" >"${module%.ko}.asm"
done
cp .config "$out/linux.config"
