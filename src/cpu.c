/* GDT/TSS, IDT and CPU exceptions. Interrupt controllers: apic.c */
#include "kernel.h"

extern void load_gdt(const void *gdtr);
extern void load_tr(void);
extern const uint64_t isr_stub_table[256];

#pragma pack(push, 1)
struct table_ptr { uint16_t limit; uint64_t base; };
struct idt_entry {
    uint16_t offset_low, selector;
    uint8_t ist, flags;
    uint16_t offset_mid;
    uint32_t offset_high, zero;
};
struct tss {
    uint32_t reserved0;
    uint64_t rsp[3], reserved1, ist[7], reserved2;
    uint16_t reserved3, iomap_base;
};
#pragma pack(pop)

struct interrupt_frame {
    uint64_t r15, r14, r13, r12, r11, r10, r9, r8, rbp, rdi, rsi, rdx, rcx, rbx, rax;
    uint64_t vector, error, rip, cs, rflags, rsp, ss;
};

static uint64_t gdt[5];
static struct tss tss;
static __declspec(align(16)) uint8_t double_fault_stack[8192];
static struct idt_entry idt[256];

static void gdt_init(void)
{
    uint64_t base = (uint64_t)&tss;
    uint64_t limit = sizeof(tss) - 1;

    tss.ist[0] = (uint64_t)(double_fault_stack + sizeof(double_fault_stack));
    tss.iomap_base = sizeof(tss);

    gdt[0] = 0;
    gdt[1] = 0x00AF9A000000FFFFull; /* 0x08: 64-bit code */
    gdt[2] = 0x00CF92000000FFFFull; /* 0x10: data */
    gdt[3] = limit | ((base & 0xFFFFFF) << 16) | (0x89ull << 40) | (((base >> 24) & 0xFF) << 56);
    gdt[4] = base >> 32;

    struct table_ptr gdtr = { sizeof(gdt) - 1, (uint64_t)gdt };
    load_gdt(&gdtr);
    load_tr();
}

static void idt_init(void)
{
    for (int i = 0; i < 256; i++) {
        uint64_t handler = isr_stub_table[i];
        idt[i].offset_low = (uint16_t)handler;
        idt[i].selector = 0x08;
        idt[i].ist = (i == 8) ? 1 : 0;
        idt[i].flags = 0x8E; /* present, interrupt gate */
        idt[i].offset_mid = (uint16_t)(handler >> 16);
        idt[i].offset_high = (uint32_t)(handler >> 32);
        idt[i].zero = 0;
    }
    struct table_ptr idtr = { sizeof(idt) - 1, (uint64_t)idt };
    __lidt(&idtr);
}

void isr_handler(struct interrupt_frame *f)
{
    if (f->vector < 32) {
        console_set_color(COLOR_WHITE, f->vector == 3 ? COLOR_BLUE : COLOR_RED);
        kprintf("\nCPU exception %u, error %x, RIP %p, CR2 %p\n",
                f->vector, f->error, f->rip, (uint64_t)__readcr2());
        if (f->vector != 3) { /* only breakpoints are resumable */
            kprintf("System halted.\n");
            for (;;) {
                _disable();
                __halt();
            }
        }
        console_set_color(COLOR_LIGHT_GREY, COLOR_BLACK);
        return;
    }
    irq_dispatch(f->vector);
}

void cpu_init(void)
{
    _disable();
    gdt_init();
    idt_init();
    pic_disable();
}
