/* Own identity-mapped page tables with large pages.
   Mapped: 0 .. max(4 GiB, top of RAM), every PCI memory BAR, the PCIe ECAM
   windows and the firmware's MMIO regions. RAM is write-back, everything
   else uncached, the framebuffer write-combining (through the PAT). */
#include "storage.h"

#define SIZE_2M (1ull << 21)
#define SIZE_1G (1ull << 30)
#define ADDR_MASK 0x000FFFFFFFFFF000ull
#define PTE_PRESENT 1ull
#define PTE_WRITE 2ull
#define PTE_PWT (1ull << 3)
#define PTE_PCD (1ull << 4)
#define PTE_LARGE (1ull << 7)
#define PTE_PAT_LARGE (1ull << 12)
#define MAX_RANGES 128

enum { MEM_WB, MEM_UC, MEM_WC };

struct range { uint64_t base, end; };

static const uint8_t *mmap;
static UINTN mmap_size, mmap_desc;
static uint64_t fb_lo, fb_hi;
static struct range ranges[MAX_RANGES];
static int range_count, gb_pages, pat_ok, la57;
static uint64_t *root;
static uint64_t pages_2m[3], pages_1g[3], table_pages, top_of_ram;

static void add_range(uint64_t base, uint64_t size)
{
    if (!size || range_count >= MAX_RANGES)
        return;
    ranges[range_count].base = base & ~(SIZE_2M - 1);
    ranges[range_count].end = (base + size + SIZE_2M - 1) & ~(SIZE_2M - 1);
    range_count++;
}

static int is_ram(UINT32 type)
{
    return (type >= EfiLoaderCode && type <= EfiConventionalMemory) ||
           type == EfiACPIReclaimMemory || type == EfiACPIMemoryNVS || type == EfiPersistentMemory;
}

/* Memory type for [addr, addr + size). MMIO in a mixed page relies on the
   firmware's MTRRs (UC), which win over a write-back page attribute. */
static int classify(uint64_t addr, uint64_t size)
{
    if (fb_hi > fb_lo && addr < fb_hi && addr + size > fb_lo)
        return (addr >= fb_lo && addr + size <= fb_hi && pat_ok) ? MEM_WC : MEM_UC;
    for (UINTN off = 0; off < mmap_size; off += mmap_desc) {
        const EFI_MEMORY_DESCRIPTOR *d = (const EFI_MEMORY_DESCRIPTOR *)(mmap + off);
        uint64_t end = d->PhysicalStart + d->NumberOfPages * PAGE_SIZE;
        if (is_ram(d->Type) && addr < end && addr + size > d->PhysicalStart)
            return MEM_WB;
    }
    return MEM_UC;
}

static uint64_t attributes(int type)
{
    if (type == MEM_UC)
        return PTE_PCD | PTE_PWT; /* PAT entry 3: UC */
    if (type == MEM_WC)
        return PTE_PAT_LARGE;     /* PAT entry 4: set to WC below */
    return 0;                     /* PAT entry 0: WB */
}

static uint64_t *new_table(void)
{
    uint64_t *t = page_alloc(1);
    if (!t) {
        kprintf("paging: out of memory\n");
        for (;;)
            __halt();
    }
    memset(t, 0, PAGE_SIZE);
    table_pages++;
    return t;
}

static uint64_t *child(uint64_t *table, uint64_t index)
{
    if (!(table[index] & PTE_PRESENT))
        table[index] = (uint64_t)new_table() | PTE_PRESENT | PTE_WRITE;
    return (uint64_t *)(table[index] & ADDR_MASK);
}

/* 1 GiB page possible: whole gigabyte has one memory type */
static int uniform_gb(uint64_t addr, int *type)
{
    *type = classify(addr, SIZE_2M);
    for (uint64_t a = addr + SIZE_2M; a < addr + SIZE_1G; a += SIZE_2M)
        if (classify(a, SIZE_2M) != *type)
            return 0;
    return 1;
}

static void map_range(uint64_t base, uint64_t end)
{
    for (uint64_t a = base; a < end;) {
        uint64_t *pml4 = la57 ? child(root, (a >> 48) & 511) : root;
        uint64_t *pdpt = child(pml4, (a >> 39) & 511);
        uint64_t i = (a >> 30) & 511;
        int type;
        if (pdpt[i] & PTE_LARGE) { /* already a 1 GiB page */
            a = (a & ~(SIZE_1G - 1)) + SIZE_1G;
            continue;
        }
        if (gb_pages && !pdpt[i] && !(a & (SIZE_1G - 1)) && a + SIZE_1G <= end &&
            uniform_gb(a, &type)) {
            pdpt[i] = a | PTE_PRESENT | PTE_WRITE | PTE_LARGE | attributes(type);
            pages_1g[type]++;
            a += SIZE_1G;
            continue;
        }
        uint64_t *pd = child(pdpt, i);
        uint64_t j = (a >> 21) & 511;
        if (!pd[j]) {
            type = classify(a, SIZE_2M);
            pd[j] = a | PTE_PRESENT | PTE_WRITE | PTE_LARGE | attributes(type);
            pages_2m[type]++;
        }
        a += SIZE_2M;
    }
}

/* Adds every memory BAR of every PCI function. Interrupts must be off and
   nothing may be drawn: decoding is briefly off (the framebuffer is a BAR). */
static void add_pci_bars(void)
{
    for (uint32_t bus = 0; bus < 256; bus++) {
        for (uint32_t dev = 0; dev < 32; dev++) {
            for (uint32_t fn = 0; fn < 8; fn++) {
                uint32_t a = 0x80000000u | (bus << 16) | (dev << 11) | (fn << 8);
                if ((pci_read(a, 0) & 0xFFFF) == 0xFFFF) {
                    if (fn == 0)
                        break;
                    continue;
                }
                uint32_t header = (pci_read(a, 0x0C) >> 16) & 0xFF;
                uint32_t bars = (header & 0x7F) == 0 ? 6 : (header & 0x7F) == 1 ? 2 : 0;
                uint32_t command = pci_read(a, 0x04) & 0xFFFF;
                for (uint32_t b = 0; b < bars; b++) {
                    uint32_t reg = 0x10 + b * 4, low = pci_read(a, reg);
                    if (low & 1) /* I/O BAR */
                        continue;
                    int is64 = ((low >> 1) & 3) == 2 && b + 1 < bars;
                    uint32_t high = is64 ? pci_read(a, reg + 4) : 0;
                    pci_write(a, 0x04, command & ~2u); /* memory decode off */
                    pci_write(a, reg, 0xFFFFFFFF);
                    uint64_t mask = pci_read(a, reg) & ~0xFull;
                    pci_write(a, reg, low);
                    if (is64) {
                        pci_write(a, reg + 4, 0xFFFFFFFF);
                        mask |= (uint64_t)pci_read(a, reg + 4) << 32;
                        pci_write(a, reg + 4, high);
                    } else {
                        mask |= 0xFFFFFFFF00000000ull;
                    }
                    pci_write(a, 0x04, command);
                    uint64_t base = ((uint64_t)high << 32) | (low & ~0xFull);
                    if (base && mask && ~mask < (1ull << 40)) {
                        uint64_t size = ~mask + 1;
                        add_range(base, size);
                        /* The prefetchable BAR holding the framebuffer is all
                           video memory: write-combine all of it. */
                        if ((low & 8) && fb_lo >= base && fb_hi <= base + size) {
                            fb_lo = base;
                            fb_hi = base + size;
                        }
                    }
                    b += is64;
                }
                if (fn == 0 && !(header & 0x80))
                    break; /* single-function device */
            }
        }
    }
}

void paging_init(const void *map, UINTN map_size, UINTN desc_size, uint64_t fb_base, uint64_t fb_size)
{
    int cpuid[4];
    mmap = map;
    mmap_size = map_size;
    mmap_desc = desc_size;
    fb_lo = fb_base;
    fb_hi = fb_base + fb_size;

    __cpuid(cpuid, 1);
    pat_ok = (cpuid[3] >> 16) & 1;
    __cpuid(cpuid, 0x80000000);
    if ((uint32_t)cpuid[0] >= 0x80000001) {
        __cpuid(cpuid, 0x80000001);
        gb_pages = (cpuid[3] >> 26) & 1;
    }
    la57 = (__readcr4() >> 12) & 1; /* 5-level paging cannot be left in long mode */

    /* All RAM and the whole low 4 GiB (chipset, LAPIC, IOAPIC, HPET, ...). */
    top_of_ram = 4ull << 30;
    range_count = 1; /* slot 0: mapped first, so it can use 1 GiB pages */
    for (UINTN off = 0; off < map_size; off += desc_size) {
        const EFI_MEMORY_DESCRIPTOR *d = (const EFI_MEMORY_DESCRIPTOR *)((const uint8_t *)map + off);
        uint64_t end = d->PhysicalStart + d->NumberOfPages * PAGE_SIZE;
        if (is_ram(d->Type) && end > top_of_ram)
            top_of_ram = end;
        if (d->Type == EfiMemoryMappedIO || d->Type == EfiMemoryMappedIOPortSpace)
            add_range(d->PhysicalStart, d->NumberOfPages * PAGE_SIZE);
    }
    ranges[0].base = 0;
    ranges[0].end = (top_of_ram + SIZE_2M - 1) & ~(SIZE_2M - 1);
    add_range(fb_base, fb_size);
    add_range(__readmsr(0x1B) & ADDR_MASK, PAGE_SIZE); /* local APIC */
    const uint8_t *hpet = acpi_find("HPET");
    if (hpet && ((const struct acpi_header *)hpet)->length >= 52)
        add_range(*(const uint64_t *)(hpet + 44), 1024);
    const uint8_t *mcfg = acpi_find("MCFG");
    if (mcfg) {
        uint32_t len = ((const struct acpi_header *)mcfg)->length;
        for (uint32_t off = 44; off + 16 <= len; off += 16) {
            const uint8_t *e = mcfg + off;
            uint64_t base = *(const uint64_t *)e;
            uint8_t first = e[10], last = e[11];
            if (last >= first)
                add_range(base + ((uint64_t)first << 20), (uint64_t)(last - first + 1) << 20);
        }
    }
    add_pci_bars();

    root = new_table();
    for (int i = 0; i < range_count; i++)
        map_range(ranges[i].base, ranges[i].end);

    __writecr3((uint64_t)root);
    uint64_t cr4 = __readcr4();
    if (cr4 & 0x80) { /* flush global entries the firmware may have left */
        __writecr4(cr4 & ~0x80ull);
        __writecr4(cr4);
    }
    if (pat_ok) { /* PAT entries 0-3 as after reset (WB WT UC- UC), entry 4 = WC */
        __wbinvd();
        __writemsr(0x277, 0x0007040100070406ull);
        __wbinvd();
        __writecr3((uint64_t)root);
    }
}

void paging_info(void)
{
    static const char *names[3] = { "WB", "UC", "WC" };
    kprintf("Paging: %s, own tables (%u pages), top of RAM %x, %u ranges, PAT %s\n",
            la57 ? "5-level" : "4-level", table_pages, top_of_ram, (uint64_t)range_count,
            pat_ok ? "on (framebuffer WC)" : "unavailable");
    for (int t = 0; t < 3; t++)
        kprintf("  %s: %u x 1 GiB, %u x 2 MiB\n", names[t], pages_1g[t], pages_2m[t]);
    kprintf("  ranges:");
    for (int i = 0; i < range_count; i++)
        kprintf(" %x-%x", ranges[i].base, ranges[i].end - 1);
    kprintf("\n");
}
