/* Interrupt controllers and the system timer.
   Normal case: 8259 PIC masked, local APIC (x2APIC if available) with a
   periodic timer calibrated against the HPET or the ACPI PM timer, and
   IOAPIC routing for ISA IRQs. Without an MADT the 8259 + PIT are used. */
#include "kernel.h"

#define IA32_APIC_BASE 0x1B
#define APIC_BASE_ENABLE (1ull << 11)
#define APIC_BASE_X2 (1ull << 10)

/* LAPIC registers (xAPIC MMIO offsets; x2APIC MSR = 0x800 + offset / 16) */
#define LAPIC_ID 0x20
#define LAPIC_TPR 0x80
#define LAPIC_EOI 0xB0
#define LAPIC_SVR 0xF0
#define LAPIC_ESR 0x280
#define LAPIC_LVT_TIMER 0x320
#define LAPIC_LVT_LINT0 0x350
#define LAPIC_LVT_LINT1 0x360
#define LAPIC_LVT_ERROR 0x370
#define LAPIC_TIMER_INIT 0x380
#define LAPIC_TIMER_CUR 0x390
#define LAPIC_TIMER_DIV 0x3E0
#define LVT_MASKED (1u << 16)

#define HPET_CAP 0x00
#define HPET_CONF 0x10
#define HPET_COUNTER 0xF0
#define HPET_ENABLE 1ull
#define HPET_LEGACY 2ull

#define CALIBRATE_MS 50
#define MAX_IOAPICS 8
#define MAX_OVERRIDES 16

struct ioapic { volatile uint32_t *regs; uint32_t gsi_base, count; };
struct override { uint8_t source; uint32_t gsi; uint16_t flags; };

static volatile uint64_t ticks;
static void (*handlers[256])(void);
static int apic_mode;  /* 0 = legacy 8259 */
static int x2apic, x2apic_switched;
static volatile uint32_t *lapic;
static uint32_t bsp_id, cpu_count;
static struct ioapic ioapics[MAX_IOAPICS];
static int ioapic_count;
static struct override overrides[MAX_OVERRIDES];
static int override_count;
static volatile uint64_t *hpet;
static uint64_t hpet_conf_found;
static const char *timer_source = "PIT (legacy 8259)";
static uint64_t lapic_hz;
static uint32_t boot_lint0, boot_svr, boot_tpr; /* firmware state, for diagnostics */ /* timer counts per second after the divider */

/* ---- 8259 ---- */

static void pic_program(uint8_t base, uint8_t mask_master, uint8_t mask_slave)
{
    __outbyte(0x20, 0x11); __outbyte(0xA0, 0x11);       /* start init */
    __outbyte(0x21, base); __outbyte(0xA1, (uint8_t)(base + 8));
    __outbyte(0x21, 0x04); __outbyte(0xA1, 0x02);       /* cascade wiring */
    __outbyte(0x21, 0x01); __outbyte(0xA1, 0x01);       /* 8086 mode */
    __outbyte(0x21, mask_master); __outbyte(0xA1, mask_slave);
}

void pic_disable(void)
{
    /* Spurious IRQ7/IRQ15 of the masked PIC then arrive at 0x27/0x2F. */
    pic_program(0x20, 0xFF, 0xFF);
}

/* ---- local APIC ---- */

static uint32_t lapic_read(uint32_t reg)
{
    if (x2apic)
        return (uint32_t)__readmsr(0x800 + reg / 16);
    return lapic[reg / 4];
}

static void lapic_write(uint32_t reg, uint32_t value)
{
    if (x2apic)
        __writemsr(0x800 + reg / 16, value);
    else
        lapic[reg / 4] = value;
}

static void lapic_eoi(void)
{
    lapic_write(LAPIC_EOI, 0); /* x2APIC: must be 0 */
}

/* ---- IOAPIC ---- */

static uint32_t ioapic_read(const struct ioapic *io, uint32_t reg)
{
    io->regs[0] = reg;
    return io->regs[4];
}

static void ioapic_write(const struct ioapic *io, uint32_t reg, uint32_t value)
{
    io->regs[0] = reg;
    io->regs[4] = value;
}

int irq_route_gsi(uint32_t gsi, unsigned vector, int level, int active_low)
{
    for (int i = 0; i < ioapic_count; i++) {
        const struct ioapic *io = &ioapics[i];
        if (gsi < io->gsi_base || gsi >= io->gsi_base + io->count)
            continue;
        uint32_t pin = gsi - io->gsi_base;
        uint32_t low = (vector & 0xFF) | (active_low ? 1u << 13 : 0) | (level ? 1u << 15 : 0);
        ioapic_write(io, 0x10 + pin * 2, LVT_MASKED);
        ioapic_write(io, 0x11 + pin * 2, bsp_id << 24); /* physical destination */
        ioapic_write(io, 0x10 + pin * 2, low);          /* unmask last */
        return 0;
    }
    return -1;
}

int irq_route_isa(unsigned irq, unsigned vector)
{
    if (!apic_mode) { /* 8259 at 0x30: vector is fixed */
        if (irq >= 16 || vector != VEC_TIMER + irq)
            return -1;
        uint16_t port = irq < 8 ? 0x21 : 0xA1;
        __outbyte(port, (uint8_t)(__inbyte(port) & ~(1 << (irq & 7))));
        if (irq >= 8)
            __outbyte(0x21, (uint8_t)(__inbyte(0x21) & ~4));
        return 0;
    }
    uint32_t gsi = irq;
    int level = 0, low = 0; /* ISA default: edge, active high */
    for (int i = 0; i < override_count; i++) {
        if (overrides[i].source != irq)
            continue;
        gsi = overrides[i].gsi;
        uint16_t polarity = overrides[i].flags & 3, trigger = (overrides[i].flags >> 2) & 3;
        low = polarity == 3;
        level = trigger == 3;
    }
    return irq_route_gsi(gsi, vector, level, low);
}

void irq_set_handler(unsigned vector, void (*handler)(void))
{
    handlers[vector & 0xFF] = handler;
}

void irq_dispatch(uint64_t vector)
{
    if (vector == VEC_SPURIOUS && apic_mode)
        return; /* no EOI for spurious interrupts */
    if (vector < 0x30) /* spurious IRQ7/15 of the masked 8259 */
        return;
    if (vector == VEC_TIMER)
        ticks++;
    else if (handlers[vector])
        handlers[vector]();
    if (apic_mode) {
        lapic_eoi();
    } else if (vector < 0x40) {
        if (vector >= 0x38)
            __outbyte(0xA0, 0x20);
        __outbyte(0x20, 0x20);
    }
}

uint64_t timer_ticks(void)
{
    return ticks;
}

/* ---- MADT ---- */

static int parse_madt(void)
{
    const uint8_t *m = acpi_find("APIC");
    if (!m)
        return 0;
    uint32_t len = ((const struct acpi_header *)m)->length;
    uint8_t bsp_uid = 0xFF;
    int have_uid = 0;

    for (uint32_t off = 44; off + 2 <= len && m[off + 1] >= 2; off += m[off + 1]) {
        const uint8_t *e = m + off;
        switch (e[0]) {
        case 0: /* processor local APIC: uid, id, flags (enabled | online capable) */
            if (*(const uint32_t *)(e + 4) & 3)
                cpu_count++;
            if (e[3] == bsp_id) { bsp_uid = e[2]; have_uid = 1; }
            break;
        case 9: /* processor local x2APIC */
            if (*(const uint32_t *)(e + 8) & 3)
                cpu_count++;
            break;
        case 1: /* IOAPIC */
            if (ioapic_count < MAX_IOAPICS) {
                struct ioapic *io = &ioapics[ioapic_count++];
                io->regs = (volatile uint32_t *)(uint64_t)*(const uint32_t *)(e + 4);
                io->gsi_base = *(const uint32_t *)(e + 8);
            }
            break;
        case 2: /* interrupt source override, ISA bus */
            if (override_count < MAX_OVERRIDES && e[2] == 0) {
                struct override *o = &overrides[override_count++];
                o->source = e[3];
                o->gsi = *(const uint32_t *)(e + 4);
                o->flags = *(const uint16_t *)(e + 8);
            }
            break;
        }
    }
    /* Local APIC NMI entries (LINT0/1) for this CPU. */
    for (uint32_t off = 44; off + 2 <= len && m[off + 1] >= 2; off += m[off + 1]) {
        const uint8_t *e = m + off;
        if (e[0] != 4 || (e[2] != 0xFF && !(have_uid && e[2] == bsp_uid)) || e[5] > 1)
            continue;
        uint16_t flags = *(const uint16_t *)(e + 3);
        uint32_t lvt = 0x400 /* NMI */ | ((flags & 3) == 3 ? 1u << 13 : 0) |
                       (((flags >> 2) & 3) == 3 ? 1u << 15 : 0);
        lapic_write(e[5] ? LAPIC_LVT_LINT1 : LAPIC_LVT_LINT0, lvt);
    }
    return ioapic_count > 0;
}

/* ---- calibration ---- */

static uint32_t lapic_elapsed(void)
{
    return 0xFFFFFFFFu - lapic_read(LAPIC_TIMER_CUR);
}

static void lapic_count_start(void)
{
    lapic_write(LAPIC_LVT_TIMER, LVT_MASKED | VEC_TIMER); /* one-shot, masked */
    lapic_write(LAPIC_TIMER_DIV, 0x3);                     /* divide by 16 */
    lapic_write(LAPIC_TIMER_INIT, 0xFFFFFFFFu);
}

static uint32_t calibrate_hpet(void)
{
    uint64_t period_fs = hpet[HPET_CAP / 8] >> 32;
    if (!period_fs || period_fs > 100000000) /* at most 100 ns per tick */
        return 0;
    uint32_t wait = (uint32_t)(CALIBRATE_MS * 1000000000000ull / period_fs);
    volatile uint32_t *counter = (volatile uint32_t *)((uint8_t *)hpet + HPET_COUNTER);
    uint32_t start = *counter;
    lapic_count_start();
    while (*counter - start < wait)
        _mm_pause();
    return lapic_elapsed();
}

static uint32_t calibrate_pm(void)
{
    uint32_t mask = acpi_pm_timer_bits() == 32 ? 0xFFFFFFFFu : 0xFFFFFFu;
    uint32_t wait = 3579545u * CALIBRATE_MS / 1000;
    uint32_t start = acpi_pm_timer_read();
    lapic_count_start();
    while (((acpi_pm_timer_read() - start) & mask) < wait)
        _mm_pause();
    return lapic_elapsed();
}

static uint32_t calibrate_pit(void)
{
    uint16_t count = (uint16_t)(1193182u * CALIBRATE_MS / 1000);
    __outbyte(0x61, (uint8_t)(__inbyte(0x61) & ~3)); /* gate low, speaker off */
    __outbyte(0x43, 0xB0);                          /* channel 2, mode 0 */
    __outbyte(0x42, (uint8_t)count);
    __outbyte(0x42, (uint8_t)(count >> 8));
    __outbyte(0x61, (uint8_t)(__inbyte(0x61) | 1)); /* gate high: count */
    lapic_count_start();
    for (uint32_t i = 0; i < 100000000 && !(__inbyte(0x61) & 0x20); i++)
        _mm_pause();
    uint32_t elapsed = lapic_elapsed();
    __outbyte(0x61, (uint8_t)(__inbyte(0x61) & ~1));
    return elapsed;
}

static void hpet_init(void)
{
    const uint8_t *t = acpi_find("HPET");
    if (!t || ((const struct acpi_header *)t)->length < 52 || t[40] != 0)
        return; /* address must be system memory */
    hpet = (volatile uint64_t *)*(const uint64_t *)(t + 44);
    if (!hpet)
        return;
    uint64_t conf = hpet[HPET_CONF / 8];
    hpet_conf_found = conf | (1ull << 63); /* bit 63: "was read" */
    uint32_t timers = (uint32_t)((hpet[HPET_CAP / 8] >> 8) & 31) + 1;
    /* Firmware may have left legacy replacement on: then IRQ0/IRQ8 come
       from HPET timers 0/1 instead of the PIT/RTC. Turn that off and stop
       every comparator from interrupting; keep the main counter running. */
    for (uint32_t i = 0; i < timers; i++)
        hpet[(0x100 + 0x20 * i) / 8] &= ~4ull; /* Tn_INT_ENB_CNF */
    hpet[HPET_CONF / 8] = (conf & ~HPET_LEGACY) | HPET_ENABLE;
}

/* ---- init ---- */

static void legacy_init(void)
{
    uint16_t divisor = (uint16_t)(1193182 / TIMER_HZ);
    apic_mode = 0;
    pic_program(0x30, 0xFE, 0xFF); /* IRQ0 = VEC_TIMER; IRQ1 = VEC_KEYBOARD */
    __outbyte(0x43, 0x36);
    __outbyte(0x40, (uint8_t)divisor);
    __outbyte(0x40, (uint8_t)(divisor >> 8));
}

void apic_init(void)
{
    int cpuid[4];
    __cpuid(cpuid, 1);
    if (!(cpuid[3] & (1 << 9)) || !acpi_find("APIC")) { /* no APIC or no MADT */
        legacy_init();
        return;
    }

    uint64_t base = __readmsr(IA32_APIC_BASE);
    if (base & APIC_BASE_X2) {
        x2apic = 1;
    } else if (cpuid[2] & (1 << 21)) { /* x2APIC supported: switch to it */
        __writemsr(IA32_APIC_BASE, base | APIC_BASE_ENABLE);
        __writemsr(IA32_APIC_BASE, base | APIC_BASE_ENABLE | APIC_BASE_X2);
        x2apic = x2apic_switched = 1;
    } else {
        __writemsr(IA32_APIC_BASE, base | APIC_BASE_ENABLE);
        lapic = (volatile uint32_t *)(base & 0x000FFFFFFFFFF000ull);
    }
    bsp_id = x2apic ? lapic_read(LAPIC_ID) : lapic_read(LAPIC_ID) >> 24;

    boot_lint0 = lapic_read(LAPIC_LVT_LINT0);
    boot_svr = lapic_read(LAPIC_SVR);
    boot_tpr = lapic_read(LAPIC_TPR);
    lapic_write(LAPIC_TPR, 0);
    lapic_write(LAPIC_LVT_TIMER, LVT_MASKED | VEC_TIMER);
    lapic_write(LAPIC_LVT_LINT0, LVT_MASKED); /* no ExtINT from the 8259 */
    lapic_write(LAPIC_LVT_ERROR, VEC_LAPIC_ERROR);
    lapic_write(LAPIC_SVR, 0x100 | VEC_SPURIOUS);
    lapic_write(LAPIC_ESR, 0);
    lapic_write(LAPIC_ESR, 0);

    if (!parse_madt()) { /* no IOAPIC: back to the 8259 */
        lapic_write(LAPIC_LVT_LINT0, 0x700); /* ExtINT */
        legacy_init();
        return;
    }
    for (int i = 0; i < ioapic_count; i++) { /* mask every input */
        struct ioapic *io = &ioapics[i];
        io->count = ((ioapic_read(io, 1) >> 16) & 0xFF) + 1;
        for (uint32_t pin = 0; pin < io->count; pin++)
            ioapic_write(io, 0x10 + pin * 2, LVT_MASKED);
    }
    apic_mode = 1;
    lapic_eoi();

    hpet_init();
    uint32_t counts = 0;
    if (hpet && (counts = calibrate_hpet()) != 0)
        timer_source = "LAPIC timer, calibrated with HPET";
    else if (acpi_pm_timer_bits() && (counts = calibrate_pm()) != 0)
        timer_source = "LAPIC timer, calibrated with ACPI PM timer";
    else if ((counts = calibrate_pit()) != 0)
        timer_source = "LAPIC timer, calibrated with PIT";
    lapic_hz = (uint64_t)counts * 1000 / CALIBRATE_MS;
    uint32_t per_tick = (uint32_t)(lapic_hz / TIMER_HZ);
    if (!per_tick)
        per_tick = 1;

    lapic_write(LAPIC_TIMER_DIV, 0x3);
    lapic_write(LAPIC_LVT_TIMER, VEC_TIMER | (1u << 17)); /* periodic */
    lapic_write(LAPIC_TIMER_INIT, per_tick);
}

static void interrupt_info(void)
{
    if (!apic_mode) {
        kprintf("Interrupts: 8259 PIC, timer: %s\n", timer_source);
        return;
    }
    kprintf("Local APIC: %s%s, BSP id %u, %u CPUs in MADT\n",
            x2apic ? "x2APIC" : "xAPIC", x2apic_switched ? " (enabled by DerpOS)" : "",
            (uint64_t)bsp_id, (uint64_t)cpu_count);
    kprintf("Firmware left LINT0 %x, SVR %x, TPR %x\n", (uint64_t)boot_lint0,
            (uint64_t)boot_svr, (uint64_t)boot_tpr);
    for (int i = 0; i < ioapic_count; i++)
        kprintf("IOAPIC %p: GSI %u..%u\n", (uint64_t)ioapics[i].regs,
                (uint64_t)ioapics[i].gsi_base,
                (uint64_t)(ioapics[i].gsi_base + ioapics[i].count - 1));
    for (int i = 0; i < override_count; i++)
        kprintf("ISA IRQ %u -> GSI %u, flags %x\n", (uint64_t)overrides[i].source,
                (uint64_t)overrides[i].gsi, (uint64_t)overrides[i].flags);
    if (hpet)
        kprintf("HPET %p: config at boot %x (legacy replacement %s)\n", (uint64_t)hpet,
                hpet_conf_found & 0xFFFF, (hpet_conf_found & HPET_LEGACY) ? "ON, disabled" : "off");
    else
        kprintf("HPET: none\n");
    kprintf("Timer: %s, %u kHz, %u Hz tick\n", timer_source, lapic_hz / 1000, (uint64_t)TIMER_HZ);
}

/* Shell: ACPI tables, interrupt controllers, timer and page tables. */
void platform_info(void)
{
    acpi_info();
    interrupt_info();
    paging_info();
}
