# Sourced by buildid.sh (`gpu`) and nvidia.sh, after prepare.sh and with $emul_symbols set.

# $work/exports: every exported symbol of the Linux tree and the file that exports it
list_exports() {
    # symbol, exporting file
    # nommu.c is not built (the MMU is on) and would be named instead of vmalloc.c. A tracepoint is exported under
    # the names of its parts.
    find arch/x86 block crypto drivers fs init ipc kernel lib mm net -name '*.[ch]' ! -path mm/nommu.c \
        >"$work/sources" || return 1
    # (grep's status says only that some file has no export: the result is checked for being empty instead)
    <"$work/sources" xargs grep -HE '^EXPORT_(SYMBOL|TRACEPOINT)[A-Z_]*\(' |
        sed -E 's/^([^:]+):(EXPORT_[A-Z_]*)\([[:space:]]*([A-Za-z0-9_]+).*/\3 \1 \2/' |
        awk '$3 ~ /TRACEPOINT/ {print "__tracepoint_" $1, $2; print "__traceiter_" $1, $2
                print "__SCK__tp_func_" $1, $2; next}
            {print $1, $2}' | sort -k1,1 -u >"$work/exports" &&
        [ -s "$work/exports" ] || { echo "no list of the kernel's exports"; return 1; }
}

# the folders of Linux that hold the GPU drivers and what they sit on
gpu_dirs="drivers/i2c drivers/video/backlight drivers/hwmon drivers/virtio drivers/char/agp drivers/gpu"

# The GPU drivers (#321): DRM core, its helpers, virtio-gpu and Linux's virtio core. gpu.lacks names, for every
# symbol neither the emulation layer nor these modules provide, the Linux file that exports it and who imports it.
build_gpu() {
    for sym in VIRTIO_MENU VIRTIO_PCI DRM DRM_VIRTIO_GPU DRM_VIRTIO_GPU_KMS DRM_AMDGPU DRM_I915 DRM_XE I2C HWMON; do
        case $sym in VIRTIO_MENU | DRM_VIRTIO_GPU_KMS) echo "CONFIG_$sym=y" ;; *) echo "CONFIG_$sym=m" ;; esac
    done >>.config
    make -s LLVM=1 olddefconfig || return 1
    grep -E '^CONFIG_(SMP|MMU|VIRTIO[A-Z_]*|DRM[A-Z_]*|DMA_SHARED_BUFFER|SYNC_FILE|I2C|HWMON|AUXILIARY_BUS|INTEL[A-Z_]*|AGP[A-Z_]*|SHMEM)=' .config | tr '\n' ' '
    echo
    make -s LLVM=1 -j"$jobs" modules_prepare || return 1
    # modules of an earlier build must not stand in for ones this build did not make
    find $gpu_dirs -name '*.ko' -delete || return 1
    for dir in $gpu_dirs; do
        # a driver never reaches a program's memory by itself (gpu/uaccess_lx.h)
        make -s LLVM=1 -j"$jobs" M="$dir" KBUILD_MODPOST_WARN=1 KCFLAGS="-include $work/gpu/uaccess_lx.h" modules \
            >"$work/make.log" 2>&1 ||
            { grep -m20 -E 'error' "$work/make.log"; echo "the build of $dir failed"; return 1; }
    done
    for name in drm drm_kms_helper drm_shmem_helper drm_panel_orientation_quirks virtio-gpu virtio virtio_ring \
        virtio_dma_buf virtio_pci virtio_pci_modern_dev virtio_pci_legacy_dev; do
        [ -n "$(find $gpu_dirs -name "$name.ko")" ] || { echo "$name.ko was not built"; return 1; }
    done
    : >"$work/gpu.defined"
    : >"$work/gpu.modules"
    # (drm_client_lib is not loaded: DerpOS is the display's client, gpu/kms.c)
    for module in $(find $gpu_dirs -name '*.ko' ! -name drm_client_lib.ko); do
        name=$(basename "$module" .ko)
        cp "$module" "$out/$name.ko" || return 1
        llvm-strip --strip-debug "$out/$name.ko" || return 1
        llvm-nm -u "$out/$name.ko" >"$work/nm" || return 1
        awk '{print $2}' "$work/nm" | sort -u >"$out/$name.undefined"
        llvm-nm --defined-only --extern-only "$out/$name.ko" >"$work/nm" || return 1
        awk '{print $3}' "$work/nm" >>"$work/gpu.defined"
        echo "$name" >>"$work/gpu.modules"
    done
    make -s LLVM=1 -j"$jobs" M="$work/gpu" KBUILD_MODPOST_WARN=1 modules >"$work/make.log" 2>&1 ||
        { grep -m20 -E 'error:|\*\*\*|ERROR|mismatch' "$work/make.log"; echo "the build of lxgpu failed"; return 1; }
    for name in lxgpu derpkms lxintel; do
        llvm-nm --defined-only --extern-only "$work/gpu/$name.ko" >"$work/nm" || return 1
        awk '{print $3}' "$work/nm" >>"$work/gpu.defined"
    done
    sort -u "$work/gpu.defined" "$emul_symbols" >"$work/gpu.have"
    list_exports || return 1
    while read -r name; do
        comm -23 "$out/$name.undefined" "$work/gpu.have" | sed "s/$/ $name/"
    done <"$work/gpu.modules" | sort >"$work/gpu.users"
    awk 'FILENAME == ARGV[1] {file[$1] = $2; next}
        {n[$1]++; who[$1] = who[$1] " " $2}
        END {for (s in n) print s, (s in file ? file[s] : "?"), n[s], who[s]}' "$work/exports" "$work/gpu.users" |
        sort -k2,2 -k1,1 >"$out/gpu.lacks"
    while read -r name; do
        f=$out/$name.undefined
        echo "$name: $(wc -l <"$f") imports, $(comm -23 "$f" "$work/gpu.have" | wc -l) missing"
    done <"$work/gpu.modules" | tee "$out/gpu.summary"
    echo "missing in total: $(wc -l <"$out/gpu.lacks")"
}
