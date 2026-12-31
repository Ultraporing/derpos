# Adds a group to each line "symbol file count importers..." of nvidia.sh: "symbol group file count importers...".
{
    s = $1; f = $2
    if (f ~ /drivers\/iommu|\/iommu/ || s ~ /^iommu/) g = "iommu"
    else if (f ~ /drivers\/dma-buf/) g = "dma-buf"
    else if (f ~ /drivers\/gpu|drivers\/video/ || s ~ /^(drm|hdmi|fb_|__drm)/) g = "drm-video"
    else if (f ~ /drivers\/i2c/) g = "i2c"
    else if (f ~ /drivers\/(pci|acpi|firmware)/ || s ~ /^(pci|acpi)/) g = "pci-acpi"
    else if (f ~ /kernel\/dma|lib\/scatterlist/ || s ~ /^(dma|sg_)/) g = "dma-mapping"
    else if (f ~ /kernel\/(sched|locking|rcu)|kernel\/(kthread|workqueue|smp|cpu|softirq|task_work|pid|fork|exit)\.c/)
        g = "threads-locks"
    else if (f ~ /kernel\/(time|irq)\//) g = "time-irq"
    else if (f ~ /^mm\/|arch\/x86\/mm|arch\/x86\/.*mem/) g = "memory"
    else if (f ~ /^fs\//) g = "files-proc"
    else if (f ~ /^lib\//) g = "library"
    else if (f ~ /drivers\/base/) g = "driver-core"
    else g = "rest"
    $1 = s " " g
    print
}
