#!/bin/sh
# Builds every PCI network driver of Linux's drivers/net tree that kbuild can build here, to find out what the
# emulation layer still lacks for each:  sh buildall.sh <work directory> <output directory>
# Result in the output directory: <name>.ko, <name>.undefined, and report.txt with, per module, the functions the
# emulation layer does not provide, and summary.txt with those functions counted over all modules.
. "$(dirname "$0")/prepare.sh"
set +e
emul_symbols=$work/emul.symbols
llvm-nm --defined-only "$work/emul/emul.ko" | awk '{print $3}' | sort -u >"$emul_symbols"

# enable CONFIG_$1 as a module and what its Kconfig entry needs, a few levels deep (see buildid.sh)
enable() {
    sym=$1
    depth=$2
    grep -q "^CONFIG_$sym=" .config && return 0
    [ "$depth" -gt 4 ] && return 1
    [ "$depth" -eq 0 ] && value=m || value=y
    echo "CONFIG_$sym=$value" >>.config
    file=$(grep -rl --include='Kconfig*' "^config $sym\$" drivers/net drivers/virtio net 2>/dev/null | head -1)
    for dep in $([ -n "$file" ] && awk -v sym="$sym" -f "$here/kconfigdeps.awk" "$file" | sed 's/![A-Z0-9_]*//g; s/ if .*//' |
        tr -c 'A-Z0-9_\n' ' ' | tr ' ' '\n' | grep -E '^[A-Z][A-Z0-9_]+$' | sort -u); do
        case $dep in
            PCI|NET|64BIT|X86|X86_64|HAS_IOMEM|HAS_DMA) ;;
            *) enable "$dep" $((depth + 1)) || true ;;
        esac
    done
}

make -s LLVM=1 allmodconfig
cat "$here/config" >>.config
for off in DEBUG_KERNEL KASAN UBSAN KCOV GCOV_KERNEL KCSAN KMSAN DEBUG_INFO_DWARF4 DEBUG_INFO_DWARF5 DEBUG_INFO_BTF LOCKDEP PROVE_LOCKING FTRACE KPROBES MODVERSIONS KUNIT DEBUG_KMEMLEAK KFENCE DEBUG_SPINLOCK DEBUG_MUTEXES DEBUG_LOCK_ALLOC LOCK_STAT DEBUG_WW_MUTEX_SLOWPATH DEBUG_RWSEMS DEBUG_RT_MUTEXES DEBUG_IRQFLAGS DEBUG_NET_SMALL_RTNL LOCK_TORTURE_TEST WW_MUTEX_SELFTEST DEBUG_ATOMIC_SLEEP DEBUG_PREEMPT DEBUG_LIST DEBUG_VM DEBUG_OBJECTS DMA_API_DEBUG FORTIFY_SOURCE DYNAMIC_DEBUG RANDOM_KMALLOC_CACHES KSTACK_ERASE STACKPROTECTOR STACKPROTECTOR_STRONG HUGETLB_PAGE_OPTIMIZE_VMEMMAP NET_DEV_REFCNT_TRACKER PROVE_RCU RCU_TRACE PREEMPT PREEMPT_VOLUNTARY PREEMPT_DYNAMIC TRACING DEBUG_FS PAGE_OWNER SLUB_DEBUG KGDB; do echo "# CONFIG_$off is not set" >>.config; done
make -s LLVM=1 olddefconfig
grep -E "^(# )?CONFIG_(SMP|LOCKDEP|DEBUG_LOCK_ALLOC|PROVE_LOCKING|DEBUG_SPINLOCK|PREEMPT|PREEMPT_NONE|KCOV|FORTIFY_SOURCE)[= ]" .config
echo "enabled: $(grep -c '=m$' .config) modules, $(grep -c '^CONFIG_NET_VENDOR_.*=y' .config) vendors"
make -s LLVM=1 -j"$jobs" modules_prepare
for dir in drivers/net/ethernet drivers/net/usb drivers/net/vmxnet3 drivers/net; do
    make -k -s LLVM=1 -j"$jobs" M="$dir" KBUILD_MODPOST_WARN=1 modules >"$work/make-$(echo $dir | tr / _).log" 2>&1
done
cp "$work"/make-*.log "$out/" 2>/dev/null
for l in "$work"/make-*.log; do
    echo "== $l: $(find drivers/net -name '*.ko' | wc -l) modules so far"
    grep -m6 -E 'error|Error' "$l" | cut -c1-220
done
: >"$out/report.txt"
for module in $(find drivers/net -name '*.ko'); do
    llvm-nm "$module" | grep -q '__mod_.*\(pci\|usb\|virtio\)' || continue
    name=$(basename "$module")
    cp "$module" "$out/$name"
    llvm-strip --strip-debug "$out/$name"
    llvm-nm -u "$out/$name" | awk '{print $2}' | sort -u >"$out/${name%.ko}.undefined"
    echo "$name: $(comm -23 "$out/${name%.ko}.undefined" "$emul_symbols" | tr '\n' ' ')" >>"$out/report.txt"
done
for f in "$out"/*.undefined; do comm -23 "$f" "$emul_symbols"; done | sort | uniq -c | sort -rn >"$out/summary.txt"
echo "$(ls "$out"/*.ko | wc -l) modules built"
