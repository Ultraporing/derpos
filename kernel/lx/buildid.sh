#!/bin/sh
# Builds the Linux driver for PCI devices that DerpOS has no module for yet, from the unchanged Linux source.
#   sh buildid.sh <work directory> <output directory> <vendor:device>...      (hex, e.g. 8086:10d3)
#   sh buildid.sh <work directory> <output directory> gpu                     (the DRM drivers, see build_gpu)
# Finds the folder of drivers/ whose device table lists the ID, switches its CONFIG symbols on (with the simple
# `depends on` it names), builds it and lists what the module imports that the emulation layer does not provide.
. "$(dirname "$0")/prepare.sh"
shift 2
set +e   # a folder without a hit is no error
emul_symbols=$work/emul.symbols
llvm-nm --defined-only "$work/emul/emul.ko" | awk '{print $3}' | sort -u >"$emul_symbols"

# enable CONFIG_$1 and what its Kconfig entry depends on (plain names joined with &&), a few levels deep
enable() {
    sym=$1
    depth=$2
    grep -q "^CONFIG_$sym=" .config && return 0
    [ "$depth" -gt 4 ] && return 1
    [ "$depth" -eq 0 ] && value=m || value=y
    echo "CONFIG_$sym=$value" >>.config
    file=$(grep -rl --include='Kconfig*' "^config $sym\$" . 2>/dev/null | head -1)
    for dep in $([ -n "$file" ] && awk -v sym="$sym" -f "$here/kconfigdeps.awk" "$file" | sed 's/![A-Z0-9_]*//g; s/ if .*//' |
        tr -c 'A-Z0-9_\n' ' ' | tr ' ' '\n' | grep -E '^[A-Z][A-Z0-9_]+$' | sort -u); do
        case $dep in
            PCI|NET|64BIT|X86|X86_64|HAS_IOMEM|HAS_DMA) ;;
            *) enable "$dep" $((depth + 1)) || true ;;
        esac
    done
}

# the CONFIG symbols of the object that has the matching source file (else all the folder's)
config_symbols() {
    dir=$1
    file=$(echo "$2" | tr ' ' '\n' | grep "^$dir:" | head -1 | sed 's/.*://')
    base=$(basename "$file" .c)
    object=$base
    line=$(grep -E "(^|[[:space:]])$base\.o" "$dir/Makefile" | grep -v '^obj-' | head -1)
    [ -n "$line" ] && object=$(echo "$line" | sed 's/[-+:= ].*//')
    syms=$(grep -E "^obj-\\$\(CONFIG_[A-Z0-9_]+\)[[:space:]]*\+?=.*(^|[[:space:]])$object\.o" "$dir/Makefile" |
        sed 's/.*CONFIG_//; s/).*//')
    [ -n "$syms" ] || syms=$(grep -h -o 'obj-\$(CONFIG_[A-Z0-9_]*)' "$dir/Makefile" | sed 's/.*CONFIG_//; s/)//' | sort -u)
    echo $syms
}
# builds the folder $dir with the CONFIG symbols $syms and lists what the emulation layer lacks
build_folder() {
    echo "config: $syms"
    for sym in $syms; do
        enable "$sym" 0
    done
    make -s LLVM=1 olddefconfig
    grep -E "^CONFIG_(SMP|DEBUG_SPINLOCK|LOCKDEP|PROVE_LOCKING|DEBUG_KERNEL|PREEMPT_COUNT|PREEMPTION|DEBUG_MUTEXES)=" .config | tr "\n" " "; echo
    make -s LLVM=1 -j"$jobs" modules_prepare   # auto.conf must know the new symbols
    for sym in $syms; do
        grep -q "^CONFIG_$sym=m" .config || echo "CONFIG_$sym did not stay on: a dependency is not met"
    done
    rm -f "$dir"/*.ko   # modules of an earlier build with another config must not be taken for this one
    make -s LLVM=1 -j"$jobs" M="$dir" KBUILD_MODPOST_WARN=1 modules >"$work/make.log" 2>&1 || { tail -15 "$work/make.log"; echo "the build of $dir failed"; return; }
    for module in "$dir"/*.ko; do
        [ -f "$module" ] || { tail -8 "$work/make.log"; echo "$dir built no module"; return; }
        name=$(basename "$module")
        cp "$module" "$out/$name"
        llvm-strip --strip-debug "$out/$name"
        llvm-nm -u "$out/$name" | awk '{print $2}' | sort -u >"$out/${name%.ko}.undefined"
        echo "built $name; the emulation layer lacks:"
        comm -23 "$out/${name%.ko}.undefined" "$emul_symbols" >"$out/${name%.ko}.lacks"
        tr '\n' ' ' <"$out/${name%.ko}.lacks"
        echo
    done
}

# The GPU drivers (#321): DRM core, its helpers, virtio-gpu and Linux's virtio core. gpu.lacks names, for every
# symbol neither the emulation layer nor these modules provide, the Linux file that exports it and who imports it.
build_gpu() {
    for sym in VIRTIO_MENU VIRTIO_PCI DRM DRM_VIRTIO_GPU DRM_VIRTIO_GPU_KMS; do
        case $sym in VIRTIO_MENU | DRM_VIRTIO_GPU_KMS) echo "CONFIG_$sym=y" ;; *) echo "CONFIG_$sym=m" ;; esac
    done >>.config
    make -s LLVM=1 olddefconfig
    grep -E '^CONFIG_(SMP|MMU|VIRTIO[A-Z_]*|DRM[A-Z_]*|DMA_SHARED_BUFFER|SYNC_FILE)=' .config | tr '\n' ' '
    echo
    make -s LLVM=1 -j"$jobs" modules_prepare
    for dir in drivers/virtio drivers/gpu/drm; do
        make -s LLVM=1 -j"$jobs" M="$dir" KBUILD_MODPOST_WARN=1 modules >"$work/make.log" 2>&1 ||
            { grep -m20 -E 'error' "$work/make.log"; echo "the build of $dir failed"; return 1; }
    done
    for module in $(find drivers/virtio drivers/gpu/drm -name '*.ko'); do
        name=$(basename "$module")
        cp "$module" "$out/$name"
        llvm-strip --strip-debug "$out/$name"
        llvm-nm -u "$out/$name" | awk '{print $2}' | sort -u >"$out/${name%.ko}.undefined"
        llvm-nm --defined-only --extern-only "$out/$name" | awk '{print $3}'
    done | sort -u >"$work/gpu.defined"
    sort -u "$work/gpu.defined" "$emul_symbols" >"$work/gpu.have"
    # symbol, exporting file
    find arch/x86 block crypto drivers fs init ipc kernel lib mm net -name '*.[ch]' |
        xargs grep -HE '^EXPORT_(SYMBOL|TRACEPOINT)[A-Z_]*\(' |
        sed -E 's/^([^:]+):EXPORT_[A-Z_]*\([[:space:]]*([A-Za-z0-9_]+).*/\2 \1/' | sort -k1,1 -u >"$work/exports"
    for f in "$out"/*.undefined; do
        comm -23 "$f" "$work/gpu.have" | sed "s/$/ $(basename "${f%.undefined}")/"
    done | sort >"$work/gpu.users"
    awk 'FILENAME == ARGV[1] {file[$1] = $2; next}
        {n[$1]++; who[$1] = who[$1] " " $2}
        END {for (s in n) print s, (s in file ? file[s] : "?"), n[s], who[s]}' "$work/exports" "$work/gpu.users" |
        sort -k2,2 -k1,1 >"$out/gpu.lacks"
    for f in "$out"/*.undefined; do
        echo "$(basename "${f%.undefined}"): $(wc -l <"$f") imports, $(comm -23 "$f" "$work/gpu.have" | wc -l) missing"
    done | tee "$out/gpu.summary"
    echo "missing in total: $(wc -l <"$out/gpu.lacks")"
}

for id in "$@"; do
    case $id in
        gpu) echo "== gpu"; build_gpu || exit 1; continue ;;
        dir:*)  # a whole folder: every driver its Makefile builds
            dir=${id#dir:}; echo "== $dir"
            syms=$(grep -h -o 'obj-\$(CONFIG_[A-Z0-9_]*)' "$dir/Makefile" | sed 's/.*CONFIG_//; s/)//' | sort -u)
            build_folder; continue ;;
    esac
    vendor=$(echo "${id%%:*}" | tr 'A-F' 'a-f')
    device=$(echo "${id##*:}" | tr 'A-F' 'a-f')
    echo "== $vendor:$device"
    # folders whose PCI device tables have an entry with this vendor and device (macros resolved, see finddev.awk)
    strong=
    weak=
    for d in $(grep -rIl 'MODULE_DEVICE_TABLE(pci' drivers/ | xargs -n1 dirname | sort -u); do
        defs=$work/defs.txt
        cat include/linux/pci_ids.h "$d"/*.h "$d"/*.c 2>/dev/null |
            sed -n 's/^#define[[:space:]]\{1,\}\([A-Za-z_0-9]\{1,\}\)[[:space:]]\{1,\}\(0[xX][0-9a-fA-F]\{1,\}\).*/\1 \2/p' >"$defs"
        for f in "$d"/*.c; do
            [ -f "$f" ] || continue
            case $(awk -v vendor="$vendor" -v device="$device" -f "$here/finddev.awk" "$defs" "$f") in
                strong) strong="$strong $d"; matched="$matched $d:$f"; break ;;
                weak) weak="$weak $d"; matched="$matched $d:$f"; break ;;
            esac
        done
    done
    hits=${strong:-$weak}
    # this layer has network drivers only so far: of several folders the ones under drivers/net
    net=$(for d in $hits; do case $d in drivers/net/*) echo "$d" ;; esac; done)
    hits=${net:-$hits}
    count=$(echo $hits | wc -w)
    if [ "$count" -ne 1 ]; then
        echo "no clear driver for $id (found: $count:$hits)"
        continue
    fi
    dir=$(echo $hits)
    echo "driver folder: $dir"
    syms=$(config_symbols "$dir" "$matched")
    build_folder
done
