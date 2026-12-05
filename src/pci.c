/* PCI configuration space through the 0xCF8/0xCFC ports. */
#include "storage.h"

uint32_t pci_read(uint32_t address, uint32_t reg)
{
    __outdword(0xCF8, address | (reg & 0xFC));
    return __indword(0xCFC);
}

void pci_write(uint32_t address, uint32_t reg, uint32_t value)
{
    __outdword(0xCF8, address | (reg & 0xFC));
    __outdword(0xCFC, value);
}

static void walk(void (*visit)(uint32_t address, void *ctx), void *ctx)
{
    for (uint32_t bus = 0; bus < 256; bus++) {
        for (uint32_t dev = 0; dev < 32; dev++) {
            uint32_t base = 0x80000000u | (bus << 16) | (dev << 11);
            if ((pci_read(base, 0) & 0xFFFF) == 0xFFFF)
                continue;
            uint32_t functions = (pci_read(base, 0x0C) & 0x00800000) ? 8 : 1;
            for (uint32_t f = 0; f < functions; f++) {
                uint32_t address = base | (f << 8);
                if ((pci_read(address, 0) & 0xFFFF) != 0xFFFF)
                    visit(address, ctx);
            }
        }
    }
}

static void print_function(uint32_t address, void *ctx)
{
    uint32_t id = pci_read(address, 0), cls = pci_read(address, 8) >> 8;
    (void)ctx;
    kprintf("%u:%u.%u  %x:%x  class %x\n",
            (uint64_t)((address >> 16) & 0xFF), (uint64_t)((address >> 11) & 31),
            (uint64_t)((address >> 8) & 7),
            (uint64_t)(id & 0xFFFF), (uint64_t)(id >> 16), (uint64_t)cls);
}

void pci_list(void)
{
    walk(print_function, NULL);
}

struct search {
    uint32_t class_code;
    void (*found)(uint32_t address);
};

static void match(uint32_t address, void *ctx)
{
    struct search *s = ctx;
    if (pci_read(address, 8) >> 8 == s->class_code)
        s->found(address);
}

void pci_find(uint32_t class_code, void (*found)(uint32_t address))
{
    struct search s = { class_code, found };
    walk(match, &s);
}
