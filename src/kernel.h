#ifndef KERNEL_H
#define KERNEL_H

#include <intrin.h>
#include <stdarg.h>
#include <stddef.h>
#include <stdint.h>
#include "efi.h"

/* string.c */
void *memset(void *dst, int value, size_t n);
void *memcpy(void *dst, const void *src, size_t n);
int strcmp(const char *a, const char *b);

/* serial.c */
void serial_init(void);
void serial_putc(char c);
int serial_getc(void); /* -1 if nothing received */

/* console.c : framebuffer text console, mirrored to COM1 */
enum { COLOR_BLACK, COLOR_BLUE, COLOR_GREEN, COLOR_CYAN, COLOR_RED, COLOR_MAGENTA,
       COLOR_BROWN, COLOR_LIGHT_GREY, COLOR_DARK_GREY, COLOR_LIGHT_BLUE,
       COLOR_LIGHT_GREEN, COLOR_LIGHT_CYAN, COLOR_LIGHT_RED, COLOR_LIGHT_MAGENTA,
       COLOR_YELLOW, COLOR_WHITE };
void console_init(const EFI_GOP_MODE *mode);
void console_clear(void);
void console_set_color(int fg, int bg);
void console_putc(char c);
void kprintf(const char *fmt, ...); /* %s %c %u %x %p %% ; %u/%x take uint64_t */
void console_enable_backbuffer(void); /* after memory_init: never read VRAM again */

/* cpu.c : GDT, IDT, exceptions */
#define TIMER_HZ 100
void cpu_init(void);
uint64_t timer_ticks(void); /* apic.c */

/* keyboard.c */
void keyboard_init(void);
void keyboard_irq(void);
int keyboard_getc(void); /* -1 if buffer empty */

/* memory.c */
#define PAGE_SIZE 4096
void memory_init(const void *map, UINTN map_size, UINTN desc_size);
void *page_alloc(size_t count); /* contiguous, NULL if exhausted */
void page_free(void *addr, size_t count);
uint64_t memory_total_pages(void);
uint64_t memory_free_pages(void);
void memory_reclaim_boot_services(const void *map, UINTN map_size, UINTN desc_size);
void *kmalloc(size_t size);
void kfree(void *ptr);

/* acpi.c : tables found through the EFI configuration table (call before
   ExitBootServices; the tables themselves stay valid afterwards) */
#pragma pack(push, 1)
struct acpi_header {
    char signature[4];
    uint32_t length;
    uint8_t revision, checksum;
    char oem_id[6], oem_table_id[8];
    uint32_t oem_revision, creator_id, creator_revision;
};
#pragma pack(pop)
void acpi_init(EFI_SYSTEM_TABLE *st);
const void *acpi_find(const char sig[4]); /* checksummed table or NULL */
int acpi_pm_timer_bits(void);             /* 0 = no PM timer, else 24 or 32 */
uint32_t acpi_pm_timer_read(void);        /* 3.579545 MHz counter */
int acpi_has_8042(void);                  /* 0 only if the FADT says there is none */
void acpi_info(void);                     /* shell: print tables */

/* apic.c : interrupt controllers (LAPIC/IOAPIC, 8259 fallback) and timer */
#define VEC_TIMER 0x30
#define VEC_KEYBOARD 0x31
#define VEC_LAPIC_ERROR 0xFE
#define VEC_SPURIOUS 0xFF
void pic_disable(void);                   /* remap to 0x20..0x2F and mask all */
void apic_init(void);                     /* LAPIC + IOAPIC + calibrated timer */
void irq_dispatch(uint64_t vector);       /* from isr_handler, vectors >= 32 */
void irq_set_handler(unsigned vector, void (*handler)(void));
int irq_route_isa(unsigned irq, unsigned vector); /* 0 on success */
int irq_route_gsi(uint32_t gsi, unsigned vector, int level, int active_low);
void platform_info(void);                 /* shell command "hwinfo": ACPI, APIC, timer, paging */

/* paging.c : own identity-mapped page tables */
void paging_init(const void *map, UINTN map_size, UINTN desc_size,
                 uint64_t fb_base, uint64_t fb_size);
void paging_info(void);                   /* shell: mapping summary */

/* interrupts.asm */
void call_on_stack(void (*fn)(void), void *stack_top); /* never returns */

/* files.c : disk and file commands; returns 0 if cmd is not one of them */
int files_command(const char *cmd, char *args);

/* shell.c */
void shell_run(EFI_RUNTIME_SERVICES *rt);

#endif
