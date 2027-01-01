// What Intel's drivers ask of an x86 PC: the processor's clock, facts about the page tables, PCI resources and the
// configuration space of other devices (the host bridge), and writing a file.
#include <linux/export.h>
#include <linux/fs.h>
#include <linux/ioport.h>
#include <linux/math64.h>
#include <linux/pci.h>
#include <linux/uaccess.h>
#include <asm/memtype.h>
#include <asm/msr.h>
#include <asm/pgtable.h>
#include <asm/set_memory.h>
#include <asm/tsc.h>
#include "derp.h"
#include "gpu.h"
#include "intel.h"

unsigned int tsc_khz;
EXPORT_SYMBOL(tsc_khz);

// the time stamp counter against DerpOS's clock
void lx_intel_x86_init(void)
{
	unsigned long start = dk_time_us(), now;
	u64 first = rdtsc();

	do
		now = dk_time_us();
	while (now - start < 10000);
	tsc_khz = div64_u64((rdtsc() - first) * 1000, now - start);
	USER_PTR_MAX = TASK_SIZE_MAX;
}

bool pat_enabled(void)
{
	return true; // DerpOS caches what the layer asks for with the page attribute table (dk_set_caching)
}
EXPORT_SYMBOL(pat_enabled);

pteval_t __supported_pte_mask = ~0UL;
EXPORT_SYMBOL(__supported_pte_mask);

// the end of the addresses a program may name; what it has there is checked by DerpOS at each copy
unsigned long USER_PTR_MAX; // set at the start: TASK_SIZE_MAX depends on the paging mode
EXPORT_SYMBOL(USER_PTR_MAX);

// ---- PCI
unsigned long pci_mem_start = 0xaeedbabe; // Linux's value before it has read a memory map
EXPORT_SYMBOL(pci_mem_start);

// as arch/x86/pci/i386.c
resource_size_t pcibios_align_resource(void *data, const struct resource *resource, resource_size_t size,
				       resource_size_t align)
{
	resource_size_t start = resource->start;

	if (resource->flags & IORESOURCE_IO && start & 0x300)
		start = (start + 0x3ff) & ~0x3ff;
	else if (resource->flags & IORESOURCE_MEM && start < 0x100000)
		start = 0x100000;
	return start;
}
EXPORT_SYMBOL(pcibios_align_resource);

// DerpOS does not know which addresses the bridges pass on, so it gives none out: i915 uses this only for a register
// window the firmware of very old boards left unset, and goes on without it
int pci_bus_alloc_resource(struct pci_bus *bus, struct resource *resource, resource_size_t size, resource_size_t align,
			   resource_size_t min, unsigned long type_mask, resource_alignf align_function, void *data)
{
	return -EBUSY;
}
EXPORT_SYMBOL(pci_bus_alloc_resource);

int release_resource(struct resource *old)
{
	struct resource **at;

	if (!old->parent)
		return -EINVAL;
	for (at = &old->parent->child; *at; at = &(*at)->sibling)
		if (*at == old) {
			*at = old->sibling;
			old->parent = NULL;
			return 0;
		}
	return -EINVAL;
}
EXPORT_SYMBOL(release_resource);

static int find(const struct pci_bus *bus, unsigned int devfn)
{
	struct dk_pci found;
	unsigned int index;

	for (index = 0; !dk_pci_get(index, &found); index++)
		if (found.bus == bus->number && found.devfn == devfn)
			return index;
	return -1;
}

static int config_read(struct pci_bus *bus, unsigned int devfn, int where, int bytes, u32 *value)
{
	int index = find(bus, devfn);

	*value = ~0U;
	if (index < 0 || where < 0 || where > 4096 - bytes)
		return PCIBIOS_DEVICE_NOT_FOUND;
	*value = dk_pci_read(index, where & ~3) >> (8 * (where & 3));
	return 0;
}

int pci_bus_read_config_byte(struct pci_bus *bus, unsigned int devfn, int where, u8 *value)
{
	u32 read;
	int error = config_read(bus, devfn, where, 1, &read);

	*value = read;
	return error;
}
EXPORT_SYMBOL(pci_bus_read_config_byte);

int pci_bus_read_config_word(struct pci_bus *bus, unsigned int devfn, int where, u16 *value)
{
	u32 read;
	int error = where & 1 ? PCIBIOS_BAD_REGISTER_NUMBER : config_read(bus, devfn, where, 2, &read);

	*value = error ? 0xffff : read;
	return error;
}
EXPORT_SYMBOL(pci_bus_read_config_word);

int pci_bus_write_config_byte(struct pci_bus *bus, unsigned int devfn, int where, u8 value)
{
	int index = find(bus, devfn);
	unsigned int shift = 8 * (where & 3);
	u32 old;

	if (index < 0 || where < 0 || where >= 4096)
		return PCIBIOS_DEVICE_NOT_FOUND;
	old = dk_pci_read(index, where & ~3);
	dk_pci_write(index, where & ~3, (old & ~(0xffU << shift)) | (u32)value << shift);
	return 0;
}
EXPORT_SYMBOL(pci_bus_write_config_byte);

void pci_d3cold_enable(struct pci_dev *dev)
{
	dev->no_d3cold = false;
}
EXPORT_SYMBOL(pci_d3cold_enable);

void pci_d3cold_disable(struct pci_dev *dev)
{
	dev->no_d3cold = true;
}
EXPORT_SYMBOL(pci_d3cold_disable);

// an address as the devices see it is the CPU's own on a PC
void pcibios_resource_to_bus(struct pci_bus *bus, struct pci_bus_region *region, struct resource *resource)
{
	region->start = resource->start;
	region->end = resource->end;
}
EXPORT_SYMBOL(pcibios_resource_to_bus);

// as kernel/resource.c: `new` becomes a child of `root` unless it leaves its range or meets another child
int request_resource(struct resource *root, struct resource *new)
{
	struct resource **at;

	if (new->end < new->start || new->start < root->start || new->end > root->end)
		return -EBUSY;
	for (at = &root->child; *at && (*at)->end < new->start; at = &(*at)->sibling)
		;
	if (*at && (*at)->start <= new->end)
		return -EBUSY;
	new->sibling = *at;
	new->parent = root;
	*at = new;
	return 0;
}
EXPORT_SYMBOL(request_resource);

int set_pages_uc(struct page *page, int count)
{
	return dk_set_caching(page_to_phys(page), (unsigned long)count << PAGE_SHIFT, LX_UNCACHED) ? -ENOMEM : 0;
}
EXPORT_SYMBOL(set_pages_uc);

// ---- files: only the shmem files of GPU buffers are written from inside the drivers (gem.c)
ssize_t lx_shmem_copy(struct file *file, void *data, size_t length, loff_t *at, bool write);

ssize_t kernel_write(struct file *file, const void *from, size_t count, loff_t *at)
{
	return lx_shmem_copy(file, (void *)from, count, at, true);
}
EXPORT_SYMBOL(kernel_write);
