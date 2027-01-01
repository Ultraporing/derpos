// The memory the firmware sets aside for Intel's integrated graphics ("stolen memory"), found as Linux finds it at
// its start (arch/x86/kernel/early-quirks.c: the build cuts its Intel part out, unchanged, into intel_early.inc). The
// UEFI memory map keeps that range from DerpOS already, so nothing has to be reserved.
#include <linux/init.h>
#include <linux/ioport.h>
#include <linux/pci.h>
#include <linux/pci_ids.h>
#include <drm/intel/i915_drm.h>
#include <drm/intel/pciids.h>
#include "derp.h"
#include "intel.h"

static int index_of(int bus, int slot, int func)
{
	struct dk_pci found;
	unsigned int index;

	for (index = 0; !dk_pci_get(index, &found); index++)
		if (found.bus == bus && found.devfn == PCI_DEVFN(slot, func))
			return index;
	return -1;
}

static u32 config_of(int bus, int slot, int func, int offset)
{
	int index = index_of(bus, slot, func);

	return index < 0 ? ~0U : dk_pci_read(index, offset & ~3);
}

#define read_pci_config(bus, slot, func, offset) config_of(bus, slot, func, offset)
#define read_pci_config_16(bus, slot, func, offset) ((u16)(config_of(bus, slot, func, offset) >> (8 * ((offset) & 2))))
#define read_pci_config_byte(bus, slot, func, offset) ((u8)(config_of(bus, slot, func, offset) >> (8 * ((offset) & 3))))
#define e820__range_add(base, size, type) do { } while (0)
#define e820__update_table(table) do { } while (0)
#include "intel_early.inc"

// the first of Intel's display cards on bus 0 that no one else has (a load test leaves a card alone)
void __init lx_intel_stolen_init(void)
{
	struct dk_pci found;
	unsigned int index;

	for (index = 0; !dk_pci_get(index, &found); index++)
		if (found.vendor == PCI_VENDOR_ID_INTEL && found.class_code >> 16 == PCI_BASE_CLASS_DISPLAY &&
		    !found.bus && !dk_pci_taken(index))
			intel_graphics_quirks(found.bus, PCI_SLOT(found.devfn), PCI_FUNC(found.devfn));
}
