#!/bin/sh
# Builds NVIDIA's open kernel modules (#328, MIT/GPL) from their unchanged source against the pinned Linux and lists
# what the driver layer lacks for them:  sh nvidia.sh <work directory> <output directory>
# Only the source is downloaded: no firmware, no binaries, no user-space libraries.
. "$(dirname "$0")/prepare.sh"
NVIDIA_VERSION=620.85.02
NVIDIA_SHA256=afdbd06c129d83834caee49d9764ac8fe0afb2dd07e6030db776ef18befaad58
MODULES="nvidia nvidia-modeset nvidia-drm nvidia-uvm"
set +e   # failures are handled one by one

tarball=$work/open-gpu-kernel-modules-$NVIDIA_VERSION.tar.gz
nvidia=$work/open-gpu-kernel-modules-$NVIDIA_VERSION
url=https://github.com/NVIDIA/open-gpu-kernel-modules/archive/refs/tags/$NVIDIA_VERSION.tar.gz
sum_ok() { echo "$NVIDIA_SHA256  $1" | sha256sum -c - >/dev/null 2>&1; }
if [ ! -f "$tarball" ]; then
    wget -q -O "$tarball.part" "$url" ||
        { rm -f "$tarball.part"; echo "download failed: $url (check the network of the VM and run again)"; exit 1; }
    sum_ok "$tarball.part" || {
        rm -f "$tarball.part"
        echo "wrong checksum of the download from $url: run again; if it stays, check the pinned NVIDIA_SHA256"
        exit 1
    }
    mv "$tarball.part" "$tarball" || exit 1
fi
sum_ok "$tarball" ||
    { echo "wrong checksum: $tarball (removed, run again to download it anew)"; rm -f "$tarball"; exit 1; }
[ -f "$nvidia/.unpacked" ] ||
    { rm -rf "$nvidia"; tar -C "$work" -xzf "$tarball" && touch "$nvidia/.unpacked"; } || exit 1

# The one change to NVIDIA's source: nv-vm.c tests percpu_counter.counters, which Linux has only with SMP, and DerpOS
# builds Linux for one processor. The first such #if (the test) is made to ask for SMP as well.
if ! grep -q 'NV_PERCPU_MM_COUNTER) && defined(CONFIG_SMP)' "$nvidia/kernel-open/nvidia/nv-vm.c"; then
    awk '!done && $0 == "#if defined(NV_PERCPU_MM_COUNTER)" {$0 = $0 " && defined(CONFIG_SMP)"; done = 1} {print}
        END {exit !done}' "$nvidia/kernel-open/nvidia/nv-vm.c" >"$work/nv-vm.c" &&
        cp "$work/nv-vm.c" "$nvidia/kernel-open/nvidia/nv-vm.c" || { echo "nv-vm.c is not the expected one"; exit 1; }
fi

emul_symbols=$work/emul.symbols
llvm-nm --defined-only "$work/emul/emul.ko" >"$work/nm" || exit 1
awk '{print $3}' "$work/nm" | sort -u >"$emul_symbols"
. "$here/drm.sh"
# the source tree keeps no objects of the whole-kernel build below
trap 'make -s LLVM=1 clean; rm -f Module.symvers vmlinux.symvers' EXIT

echo "== DRM"
build_gpu || exit 1
# NVIDIA's conftest.sh asks Module.symvers which functions this kernel exports and under which licence: without it
# the modules are built with other code. Only a build of the kernel writes it.
echo "== Linux (for Module.symvers)"
make -s LLVM=1 -j"$jobs" KBUILD_MODPOST_WARN=1 vmlinux modules >"$work/make.log" 2>&1 && [ -s Module.symvers ] ||
    { grep -m20 -E 'error' "$work/make.log"; echo "the build of the kernel failed"; exit 1; }

echo "== NVIDIA $NVIDIA_VERSION"
rm -rf "$nvidia/kernel-open/conftest"
find "$nvidia/kernel-open" \( -name '*.o' -o -name '*.ko' \) -delete
# NVIDIA's makefiles name gcc and binutils, not LLVM=1
make -C "$nvidia" -k -j"$jobs" modules SYSSRC="$source" NV_KERNEL_MODULES="$MODULES" KBUILD_MODPOST_WARN=1 \
    IGNORE_CC_MISMATCH=1 LLVM=1 CC=clang CXX=clang++ LD=ld.lld AR=llvm-ar OBJCOPY=llvm-objcopy \
    HOST_CC=clang HOST_CXX=clang++ HOST_LD=ld.lld >"$work/nvidia.log" 2>&1 ||
    { grep -m30 -E ': (fatal )?error:|^make.*Error' "$work/nvidia.log"
        echo "the build of the NVIDIA modules failed"; exit 1; }

# DerpOS's own extension for these modules (gpu/nv_*.c), which may lack nothing itself
llvm-nm --defined-only --extern-only "$work/gpu/lxnv.ko" >"$work/nm" || exit 1
awk '{print $3}' "$work/nm" >"$work/nvidia.defined"
llvm-nm -u "$work/gpu/lxnv.ko" >"$work/nm" || exit 1
lacks=$(awk '$2 !~ /^dk_/ {print $2}' "$work/nm" | sort -u | comm -23 - "$work/gpu.have")
[ -z "$lacks" ] || { echo "lxnv.ko lacks:" $lacks; exit 1; }
for name in $MODULES; do
    module=$nvidia/kernel-open/$name.ko
    [ -f "$module" ] || { echo "$name.ko was not built"; exit 1; }
    cp "$module" "$out/$name.ko" && llvm-strip --strip-debug "$out/$name.ko" || exit 1
    llvm-nm -u "$out/$name.ko" >"$work/nm" || exit 1
    awk '{print $2}' "$work/nm" | sort -u >"$out/$name.undefined"
    llvm-nm --defined-only --extern-only "$out/$name.ko" >"$work/nm" || exit 1
    awk '{print $3}' "$work/nm" >>"$work/nvidia.defined"
done
sort -u "$work/nvidia.defined" "$work/gpu.have" >"$work/nvidia.have"
list_exports || exit 1

# nvidia.lacks: symbol, group, exporting file, number of importers, importers
for name in $MODULES; do
    comm -23 "$out/$name.undefined" "$work/nvidia.have" | sed "s/$/ $name/"
done | sort >"$work/nvidia.users"
awk 'FILENAME == ARGV[1] {file[$1] = $2; next}
    {n[$1]++; who[$1] = who[$1] " " $2}
    END {for (s in n) print s, (s in file ? file[s] : "?"), n[s], who[s]}' "$work/exports" "$work/nvidia.users" |
    awk -f "$here/nvgroup.awk" | sort -k2,2 -k3,3 -k1,1 >"$out/nvidia.lacks"

{
    for name in $MODULES; do
        f=$out/$name.undefined
        echo "$name: $(wc -l <"$f") imports, $(comm -23 "$f" "$work/nvidia.have" | wc -l) missing"
    done
    echo "missing in total: $(wc -l <"$out/nvidia.lacks")"
    awk '{print $1}' "$out/nvidia.lacks" | sort >"$work/nvidia.names"
    awk '{print $1}' "$out/gpu.lacks" | sort >"$work/gpu.names"
    echo "of these also missing for the DRM modules: $(comm -12 "$work/nvidia.names" "$work/gpu.names" | wc -l)"
    echo "group: all, needed by nvidia-uvm, needed by nvidia-uvm alone"
    awk '{all[$2]++; uvm = 0; for (i = 5; i <= NF; i++) if ($i == "nvidia-uvm") uvm = 1
          u[$2] += uvm; if (uvm && NF == 5) only[$2]++}
         END {for (g in all) print g ": " all[g] ", " u[g] + 0 ", " only[g] + 0}' "$out/nvidia.lacks" | sort -t: -k2 -rn
} | tee "$out/nvidia.summary"
