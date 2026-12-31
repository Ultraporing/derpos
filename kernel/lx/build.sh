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
# The drivers DerpOS ships (DRIVERS in kernel/build.rs names the same ones), each as folder/module below
# drivers/net. A new one also needs its line in `config`.
drivers="ethernet/intel/e1000/e1000 ethernet/intel/e1000e/e1000e ethernet/intel/igc/igc ethernet/intel/igb/igb
ethernet/intel/e100 ethernet/realtek/r8169 ethernet/8390/ne2k-pci ethernet/amd/pcnet32
ethernet/aquantia/atlantic/atlantic ethernet/atheros/atlx/atl1 ethernet/atheros/atlx/atl2
ethernet/atheros/atl1e/atl1e ethernet/atheros/atl1c/atl1c ethernet/atheros/alx/alx ethernet/broadcom/tg3
ethernet/dec/tulip/tulip ethernet/marvell/skge ethernet/marvell/sky2 ethernet/jme ethernet/nvidia/forcedeth
ethernet/sis/sis900 ethernet/via/via-rhine ethernet/via/via-velocity vmxnet3/vmxnet3
usb/asix usb/ax88179_178a usb/aqc111 usb/smsc75xx usb/smsc95xx usb/lan78xx usb/dm9601 usb/sr9700 usb/sr9800 usb/mcs7830 usb/rndis_host"
for driver in $drivers; do
    dirname "drivers/net/$driver"
done | sort -u >"$work/driver-dirs"
while read -r dir; do
    modules "$dir" || exit 1
done <"$work/driver-dirs"
# The GPU drivers (#321), in the order the kernel loads them (kernel/src/lx/gpu.rs names the same ones): what Linux
# builds, then DerpOS's support module and its display client.
for dir in drivers/virtio drivers/gpu/drm; do
    # objects of a build with another configuration would be taken over (`derptool lxbuild gpu`, nvidia.sh)
    make -s LLVM=1 M="$dir" clean || exit 1
    modules "$dir" || exit 1
done
modules "$work/gpu" || exit 1
gpu="lxgpu virtio_ring virtio virtio_pci_modern_dev virtio_pci_legacy_dev virtio_pci virtio_dma_buf
drm_panel_orientation_quirks drm drm_shmem_helper drm_kms_helper derpkms virtio-gpu"
cp "$work/emul/emul.ko" "$work/probe/probe.ko" "$out/"
for driver in $drivers; do
    cp "drivers/net/$driver.ko" "$out/" || exit 1
done
# The kernel loads a module against the emulation layer only (which itself asks DerpOS for `dk_*`): a name it lacks
# would be found out at the start on someone's machine, so it stops the build here.
llvm-nm --defined-only --extern-only "$out/emul.ko" | awk '{print $3}' | sort -u >"$work/emul.symbols"
open=0
for name in $gpu; do
    cp "$(find "$work/gpu" drivers/virtio drivers/gpu/drm -name "$name.ko" | head -1)" "$out/" || exit 1
done
for module in "$out"/*.ko; do
    case " $(echo $gpu) " in *" $(basename "$module" .ko) "*) continue ;; esac
    case $module in
        */emul.ko) lacks=$(llvm-nm -u "$module" | awk '$2 !~ /^dk_/ {print $2}') ;;
        *) lacks=$(llvm-nm -u "$module" | awk '{print $2}' | sort -u | comm -23 - "$work/emul.symbols") ;;
    esac
    [ -z "$lacks" ] || { echo "$(basename "$module") lacks:" $lacks; open=1; }
done
# each GPU module against the layer and the GPU modules before it
cp "$work/emul.symbols" "$work/gpu.symbols"
for name in $gpu; do
    lacks=$(llvm-nm -u "$out/$name.ko" | awk '$2 !~ /^dk_/ {print $2}' | sort -u | comm -23 - "$work/gpu.symbols")
    [ -z "$lacks" ] || { echo "$name.ko lacks:" $lacks; open=1; }
    llvm-nm --defined-only --extern-only "$out/$name.ko" | awk '{print $3}' | sort -u - "$work/gpu.symbols" -o "$work/gpu.symbols"
done
[ "$open" -eq 0 ] || exit 1
for module in "$out"/*.ko; do
    llvm-strip --strip-debug "$module"
    llvm-nm -u "$module" | awk '{print $2}' >"${module%.ko}.undefined"
    llvm-readelf -S -r "$module" >"${module%.ko}.elf"
    llvm-objdump -d "$module" >"${module%.ko}.asm"
done
cp .config "$out/linux.config"
