/* ACPI tables: RSDP from the EFI configuration table, XSDT (or RSDT), FADT. */
#include "kernel.h"

#define MAX_TABLES 64

#pragma pack(push, 1)
struct rsdp {
    char signature[8];
    uint8_t checksum;
    char oem[6];
    uint8_t revision;
    uint32_t rsdt;
    uint32_t length; /* revision >= 2 from here on */
    uint64_t xsdt;
    uint8_t ext_checksum, reserved[3];
};
#pragma pack(pop)

static const struct acpi_header *tables[MAX_TABLES];
static int table_count, rsdp_revision, uses_xsdt;

/* FADT derived values */
static uint64_t pm_timer_addr;
static int pm_timer_io, pm_timer_bits;
static int i8042_state = -1; /* -1 unknown, 0 absent, 1 present */

static int checksum_ok(const void *p, uint32_t length)
{
    uint8_t sum = 0;
    for (uint32_t i = 0; i < length; i++)
        sum = (uint8_t)(sum + ((const uint8_t *)p)[i]);
    return sum == 0;
}

static int sig_eq(const char *a, const char *b, int n)
{
    for (int i = 0; i < n; i++)
        if (a[i] != b[i])
            return 0;
    return 1;
}

static int guid_eq(const EFI_GUID *a, const EFI_GUID *b)
{
    return sig_eq((const char *)a, (const char *)b, sizeof(EFI_GUID));
}

static void add_table(uint64_t address)
{
    const struct acpi_header *h = (const struct acpi_header *)address;
    if (!address || table_count >= MAX_TABLES || h->length < sizeof(*h) || h->length > (1u << 24))
        return;
    if (!checksum_ok(h, h->length))
        return;
    tables[table_count++] = h;
}

const void *acpi_find(const char sig[4])
{
    for (int i = 0; i < table_count; i++)
        if (sig_eq(tables[i]->signature, sig, 4))
            return tables[i];
    return NULL;
}

static void parse_fadt(void)
{
    const uint8_t *f = acpi_find("FACP");
    if (!f)
        return;
    const struct acpi_header *h = (const struct acpi_header *)f;
    uint32_t len = h->length;

    if (len >= 116 && (*(const uint32_t *)(f + 112) & (1u << 8)))
        pm_timer_bits = 32; /* TMR_VAL_EXT */
    else
        pm_timer_bits = 24;
    /* X_PM_TMR_BLK (generic address structure at 208) wins if valid. */
    if (len >= 220 && *(const uint64_t *)(f + 212) && f[208] <= 1) {
        pm_timer_addr = *(const uint64_t *)(f + 212);
        pm_timer_io = f[208] == 1;
    } else if (len >= 80 && *(const uint32_t *)(f + 76)) {
        pm_timer_addr = *(const uint32_t *)(f + 76);
        pm_timer_io = 1;
    }
    if (!pm_timer_addr)
        pm_timer_bits = 0;

    /* IAPC_BOOT_ARCH exists from FADT revision 3 (ACPI 2.0); bit 1 = 8042. */
    if (h->revision >= 3 && len >= 111)
        i8042_state = (*(const uint16_t *)(f + 109) & 2) ? 1 : 0;
}

void acpi_init(EFI_SYSTEM_TABLE *st)
{
    EFI_GUID acpi20 = EFI_ACPI_20_TABLE_GUID, acpi10 = EFI_ACPI_10_TABLE_GUID;
    const struct rsdp *r20 = NULL, *r10 = NULL;

    for (UINTN i = 0; i < st->NumberOfTableEntries; i++) {
        const EFI_CONFIGURATION_TABLE *t = &st->ConfigurationTable[i];
        if (guid_eq(&t->VendorGuid, &acpi20))
            r20 = t->VendorTable;
        else if (guid_eq(&t->VendorGuid, &acpi10))
            r10 = t->VendorTable;
    }
    if (r20 && (!sig_eq(r20->signature, "RSD PTR ", 8) || !checksum_ok(r20, 20)))
        r20 = NULL;
    if (r10 && (!sig_eq(r10->signature, "RSD PTR ", 8) || !checksum_ok(r10, 20)))
        r10 = NULL;
    const struct rsdp *r = r20 ? r20 : r10;
    if (!r)
        return;
    rsdp_revision = r->revision;

    if (r->revision >= 2 && r->length >= sizeof(*r) && r->xsdt && checksum_ok(r, r->length)) {
        const struct acpi_header *x = (const struct acpi_header *)r->xsdt;
        if (sig_eq(x->signature, "XSDT", 4) && checksum_ok(x, x->length)) {
            const uint8_t *e = (const uint8_t *)(x + 1);
            uint32_t n = (x->length - sizeof(*x)) / 8;
            for (uint32_t i = 0; i < n; i++)
                add_table(*(const uint64_t *)(e + i * 8)); /* entries are unaligned */
            uses_xsdt = 1;
        }
    }
    if (!uses_xsdt && r->rsdt) {
        const struct acpi_header *x = (const struct acpi_header *)(uint64_t)r->rsdt;
        if (sig_eq(x->signature, "RSDT", 4) && checksum_ok(x, x->length)) {
            const uint32_t *e = (const uint32_t *)(x + 1);
            uint32_t n = (x->length - sizeof(*x)) / 4;
            for (uint32_t i = 0; i < n; i++)
                add_table(e[i]);
        }
    }
    /* The DSDT is only referenced by the FADT. */
    const uint8_t *f = acpi_find("FACP");
    if (f) {
        uint32_t len = ((const struct acpi_header *)f)->length;
        uint64_t dsdt = 0;
        if (len >= 148)
            dsdt = *(const uint64_t *)(f + 140);
        if (!dsdt && len >= 44)
            dsdt = *(const uint32_t *)(f + 40);
        add_table(dsdt);
    }
    parse_fadt();
}

int acpi_pm_timer_bits(void)
{
    return pm_timer_bits;
}

uint32_t acpi_pm_timer_read(void)
{
    uint32_t v;
    if (pm_timer_io)
        v = __indword((unsigned short)pm_timer_addr);
    else
        v = *(volatile uint32_t *)pm_timer_addr;
    return pm_timer_bits == 32 ? v : v & 0xFFFFFF;
}

int acpi_has_8042(void)
{
    return i8042_state != 0;
}

void acpi_info(void)
{
    if (!table_count) {
        kprintf("ACPI: no tables found\n");
        return;
    }
    kprintf("ACPI rev %u via %s, tables:", (uint64_t)rsdp_revision, uses_xsdt ? "XSDT" : "RSDT");
    for (int i = 0; i < table_count; i++)
        kprintf(" %c%c%c%c", tables[i]->signature[0], tables[i]->signature[1],
                tables[i]->signature[2], tables[i]->signature[3]);
    kprintf("\nPM timer: ");
    if (pm_timer_bits)
        kprintf("%s %x, %u bit\n", pm_timer_io ? "port" : "mmio", pm_timer_addr, (uint64_t)pm_timer_bits);
    else
        kprintf("none\n");
    kprintf("i8042: %s\n", i8042_state < 0 ? "unknown (assumed)" : i8042_state ? "present" : "absent");
}
