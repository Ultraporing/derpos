// The PCI core, as far as drivers need it: matching, the device structure, configuration space, register mapping.
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/io.h>
#include <linux/dma-mapping.h>
#include "derp.h"
#include "lx_sched.h"
#include "lx_pci.h"

void lx_devres_release_all(struct device *dev);

struct lx_pci {
	unsigned int index; // for DerpOS
	u64 dma_mask;
	struct device_dma_parameters dma_parms;
	char name[16]; // "0000:00:03.0"
	int *msix;     // the interrupt numbers of its MSI-X vectors
	unsigned int vectors;
	struct pci_dev dev;
};

static unsigned int index_of(const struct pci_dev *dev)
{
	return container_of(dev, struct lx_pci, dev)->index;
}

// where the capability `id` is in configuration space, 0 if the device has none
static u8 capability(unsigned int index, u8 id)
{
	unsigned int at, left = 48;

	if (!(dk_pci_read(index, PCI_COMMAND) >> 16 & PCI_STATUS_CAP_LIST))
		return 0;
	for (at = dk_pci_read(index, PCI_CAPABILITY_LIST) & 0xfc; at >= 0x40 && left--;) {
		u32 header = dk_pci_read(index, at);

		if ((header & 0xff) == id)
			return at;
		at = header >> 8 & 0xfc;
	}
	return 0;
}

static void name_of(char *name, const struct dk_pci *found)
{
	static const char hex[] = "0123456789abcdef";

	memcpy(name, "0000:00:00.0", 13);
	name[5] = hex[found->bus >> 4];
	name[6] = hex[found->bus & 15];
	name[8] = hex[PCI_SLOT(found->devfn) >> 4];
	name[9] = hex[PCI_SLOT(found->devfn) & 15];
	name[11] = hex[PCI_FUNC(found->devfn)];
}

static bool matches(const struct pci_device_id *id, const struct dk_pci *found)
{
	return (id->vendor == PCI_ANY_ID || id->vendor == found->vendor) &&
	       (id->device == PCI_ANY_ID || id->device == found->device) &&
	       (id->subvendor == PCI_ANY_ID || id->subvendor == found->sub_vendor) &&
	       (id->subdevice == PCI_ANY_ID || id->subdevice == found->sub_device) &&
	       !((id->class ^ found->class_code) & id->class_mask);
}

static struct lx_pci *new_device(unsigned int index, const struct dk_pci *found)
{
	struct lx_pci *own = dk_alloc(sizeof(*own), 64);
	struct pci_bus *bus = dk_alloc(sizeof(*bus), 64);
	struct pci_dev *dev;
	unsigned int bar;

	if (!own || !bus)
		return NULL;
	own->index = index;
	dev = &own->dev;
	name_of(own->name, found);
	dev->dev.kobj.name = own->name;
	dev->dev.bus = &pci_bus_type; // dev_is_pci
	INIT_LIST_HEAD(&dev->dev.devres_head);
	mutex_init(&dev->dev.mutex);
	bus->number = found->bus;
	dev->bus = bus;
	dev->vendor = found->vendor;
	dev->device = found->device;
	dev->subsystem_vendor = found->sub_vendor;
	dev->subsystem_device = found->sub_device;
	dev->class = found->class_code;
	dev->revision = found->revision;
	dev->devfn = found->devfn;
	dev->pcie_cap = capability(index, PCI_CAP_ID_EXP);
	dev->pm_cap = capability(index, PCI_CAP_ID_PM);
	// a number the driver passes back to request_irq; DerpOS asks the handler itself
	dev->irq = index + 1;
	own->dma_mask = DMA_BIT_MASK(32);
	dev->dev.dma_mask = &own->dma_mask;
	dev->dev.dma_parms = &own->dma_parms;
	dev->dev.coherent_dma_mask = DMA_BIT_MASK(32);
	for (bar = 0; bar < 6; bar++) {
		unsigned long start = 0, size;
		int io = 0;

		size = dk_pci_bar(index, bar, &start, &io);
		if (!size)
			continue;
		dev->resource[bar].start = start;
		dev->resource[bar].end = start + size - 1;
		dev->resource[bar].flags = io ? IORESOURCE_IO : IORESOURCE_MEM;
	}
	return own;
}

// each function has one pci_dev, whoever asks for it
#define DEVICES 16
static struct lx_pci *known[DEVICES];

static struct lx_pci *device_at(unsigned int index, const struct dk_pci *found)
{
	struct lx_pci *own;
	unsigned int i;

	for (i = 0; i < DEVICES && known[i]; i++)
		if (known[i]->index == index)
			return known[i];
	own = new_device(index, found);
	if (own && i < DEVICES)
		known[i] = own;
	return own;
}

struct pci_dev *lx_pci_device(unsigned int index, const struct dk_pci *found)
{
	struct lx_pci *own = device_at(index, found);

	return own ? &own->dev : NULL;
}

int __pci_register_driver(struct pci_driver *driver, struct module *owner, const char *name)
{
	struct dk_pci found;
	unsigned int index;

	if (!lx_pages_init())
		return -ENOMEM;
	for (index = 0; !dk_pci_get(index, &found); index++) {
		const struct pci_device_id *id;

		for (id = driver->id_table; id->vendor || id->subvendor || id->class_mask; id++) {
			struct lx_pci *own;
			int error;

			if (!matches(id, &found))
				continue;
			// a device DerpOS drives itself stays with it
			if (dk_pci_taken(index))
				break;
			own = device_at(index, &found);
			if (!own)
				return -ENOMEM;
			if (own->dev.driver)
				break; // one driver a function: it stays with the one that has it
			own->dev.driver = driver;
			own->dev.dev.driver = &driver->driver;
			driver->driver.name = name;
			// a device the driver does not take is not an error of the registration
			error = driver->probe(&own->dev, id);
			if (error) {
				pr_warn("%s: probe of %s failed with error %d\n", name, own->name, error);
				lx_devres_release_all(&own->dev.dev);
				own->dev.driver = NULL;
				own->dev.dev.driver = NULL;
			}
			break;
		}
	}
	return 0;
}

void pci_unregister_driver(struct pci_driver *driver)
{
}

// DerpOS maps all of physical memory one to one.
void __iomem *ioremap(resource_size_t start, unsigned long size)
{
	return (void __iomem *)start;
}

void iounmap(volatile void __iomem *address)
{
}

void __iomem *pci_ioremap_bar(struct pci_dev *dev, int bar)
{
	if (bar < 0 || bar > 5 || !(dev->resource[bar].flags & IORESOURCE_MEM))
		return NULL;
	return (void __iomem *)dev->resource[bar].start;
}

static void command(const struct pci_dev *dev, u16 set, u16 clear)
{
	u32 value = dk_pci_read(index_of(dev), PCI_COMMAND) & 0xffff;

	dk_pci_write(index_of(dev), PCI_COMMAND, (value & ~clear) | set);
}

int pci_enable_device(struct pci_dev *dev)
{
	// no interrupt pin: DerpOS does not route it, it asks the handler instead
	command(dev, PCI_COMMAND_IO | PCI_COMMAND_MEMORY | PCI_COMMAND_INTX_DISABLE, 0);
	return 0;
}

int pci_enable_device_mem(struct pci_dev *dev)
{
	command(dev, PCI_COMMAND_MEMORY | PCI_COMMAND_INTX_DISABLE, 0);
	return 0;
}

void pci_disable_device(struct pci_dev *dev)
{
	command(dev, 0, PCI_COMMAND_MASTER);
}

void pci_set_master(struct pci_dev *dev)
{
	command(dev, PCI_COMMAND_MASTER, 0);
}

int pci_set_mwi(struct pci_dev *dev)
{
	command(dev, PCI_COMMAND_INVALIDATE, 0);
	return 0;
}

void pci_clear_mwi(struct pci_dev *dev)
{
	command(dev, 0, PCI_COMMAND_INVALIDATE);
}

int pci_read_config_word(const struct pci_dev *dev, int where, u16 *value)
{
	if (where < 0 || where > 254 || where & 1) {
		*value = 0xffff;
		return PCIBIOS_BAD_REGISTER_NUMBER;
	}
	*value = dk_pci_read(index_of(dev), where & ~3) >> (8 * (where & 2));
	return 0;
}

int pci_select_bars(struct pci_dev *dev, unsigned long flags)
{
	int bar, bars = 0;

	for (bar = 0; bar < 6; bar++)
		if (dev->resource[bar].flags & flags)
			bars |= 1 << bar;
	return bars;
}

int pci_request_selected_regions(struct pci_dev *dev, int bars, const char *name)
{
	return 0;
}

void pci_release_selected_regions(struct pci_dev *dev, int bars)
{
}

int pci_write_config_word(const struct pci_dev *dev, int where, u16 value)
{
	unsigned int shift = 8 * (where & 2);
	u32 old;

	if (where < 0 || where > 254 || where & 1)
		return PCIBIOS_BAD_REGISTER_NUMBER;
	old = dk_pci_read(index_of(dev), where & ~3);
	dk_pci_write(index_of(dev), where & ~3, (old & ~(0xffffU << shift)) | (u32)value << shift);
	return 0;
}

int pcie_capability_read_word(struct pci_dev *dev, int position, u16 *value)
{
	*value = 0;
	if (!dev->pcie_cap)
		return PCIBIOS_FUNC_NOT_SUPPORTED;
	return pci_read_config_word(dev, dev->pcie_cap + position, value);
}

int pcie_capability_write_word(struct pci_dev *dev, int position, u16 value)
{
	if (!dev->pcie_cap)
		return PCIBIOS_FUNC_NOT_SUPPORTED;
	return pci_write_config_word(dev, dev->pcie_cap + position, value);
}

int pcie_capability_clear_and_set_word_locked(struct pci_dev *dev, int position, u16 clear, u16 set)
{
	u16 value;
	int error = pcie_capability_read_word(dev, position, &value);

	return error ? error : pcie_capability_write_word(dev, position, (value & ~clear) | set);
}

void pci_clear_master(struct pci_dev *dev)
{
	command(dev, 0, PCI_COMMAND_MASTER);
}

// no power management: devices stay on

int pci_set_power_state(struct pci_dev *dev, pci_power_t state)
{
	return 0;
}

int pci_enable_wake(struct pci_dev *dev, pci_power_t state, bool enable)
{
	return 0;
}

int pci_wake_from_d3(struct pci_dev *dev, bool enable)
{
	return 0;
}

int pcix_get_mmrbc(struct pci_dev *dev)
{
	return -EINVAL;
}

int pcix_set_mmrbc(struct pci_dev *dev, int bytes)
{
	return -EINVAL;
}

MODULE_DESCRIPTION("DerpOS: Linux driver interfaces");
MODULE_LICENSE("GPL");

// One MSI message: DerpOS routes it and only wakes whoever waits for the network; the driver's handler still runs
// from lx_run under DerpOS's lock, never in interrupt context. dev->irq stays the number request_irq gets.
int pci_enable_msi(struct pci_dev *dev)
{
	if (dk_pci_msi(index_of(dev)) != 0)
		return -ENOSYS;
	dev->msi_enabled = 1;
	lx_irq_msi(dev->irq);
	return 0;
}

int pci_read_config_byte(const struct pci_dev *dev, int where, u8 *value)
{
	if (where < 0 || where > 255) {
		*value = 0xff;
		return PCIBIOS_BAD_REGISTER_NUMBER;
	}
	*value = dk_pci_read(index_of(dev), where & ~3) >> (8 * (where & 3));
	return 0;
}

int pci_write_config_byte(const struct pci_dev *dev, int where, u8 value)
{
	unsigned int shift = 8 * (where & 3);
	u32 old;

	if (where < 0 || where > 255)
		return PCIBIOS_BAD_REGISTER_NUMBER;
	old = dk_pci_read(index_of(dev), where & ~3);
	dk_pci_write(index_of(dev), where & ~3, (old & ~(0xffU << shift)) | (u32)value << shift);
	return 0;
}

// Up to `max` MSI-X vectors, one DerpOS interrupt each; how many there are, or -ENOSPC if fewer than `min`.
static int enable_msix(struct pci_dev *dev, unsigned int min, unsigned int max)
{
	struct lx_pci *own = container_of(dev, struct lx_pci, dev);
	u8 at = capability(own->index, PCI_CAP_ID_MSIX);
	unsigned int count, n;

	if (!at)
		return -ENOSPC;
	count = min(max, (dk_pci_read(own->index, at) >> 16 & 0x7ff) + 1);
	kfree(own->msix);
	own->msix = kcalloc(count, sizeof(int), GFP_KERNEL);
	if (!own->msix)
		return -ENOMEM;
	for (n = 0; n < count; n++) {
		int slot = dk_pci_msix(own->index, n);

		if (slot < 0)
			break;
		own->msix[n] = slot + 1;
		lx_irq_msix(own->msix[n]);
	}
	if (n < min)
		return -ENOSPC;
	own->vectors = n;
	dev->msix_enabled = 1;
	return n;
}

// MSI-X for a driver that takes nothing less, else one MSI message or the interrupt line DerpOS asks the handler
// for anyway
int pci_alloc_irq_vectors(struct pci_dev *dev, unsigned int min, unsigned int max, unsigned int flags)
{
	if ((flags & (PCI_IRQ_MSIX | PCI_IRQ_MSI)) == PCI_IRQ_MSIX)
		return enable_msix(dev, min, max);
	if (flags & PCI_IRQ_MSI)
		pci_enable_msi(dev);
	return min > 1 ? -ENOSPC : 1;
}

int pci_irq_vector(struct pci_dev *dev, unsigned int nr)
{
	struct lx_pci *own = container_of(dev, struct lx_pci, dev);

	if (dev->msix_enabled)
		return nr < own->vectors ? own->msix[nr] : -EINVAL;
	return nr ? -EINVAL : dev->irq;
}

u8 pci_find_next_capability(struct pci_dev *dev, u8 pos, int cap)
{
	unsigned int index = index_of(dev), left = 48, at;

	for (at = dk_pci_read(index, pos & 0xfc) >> 8 & 0xfc; at >= 0x40 && left--;) {
		u32 header = dk_pci_read(index, at);

		if ((header & 0xff) == cap)
			return at;
		at = header >> 8 & 0xfc;
	}
	return 0;
}

void __iomem *pci_iomap_range(struct pci_dev *dev, int bar, unsigned long offset, unsigned long max)
{
	void __iomem *start = pci_iomap(dev, bar, 0);

	if (!start || offset >= pci_resource_len(dev, bar))
		return NULL;
	return start + offset;
}

int pcim_enable_device(struct pci_dev *dev)
{
	return pci_enable_device(dev);
}

void __iomem *pcim_iomap_region(struct pci_dev *dev, int bar, const char *name)
{
	void __iomem *address = pci_ioremap_bar(dev, bar);

	return address ? address : IOMEM_ERR_PTR(-EINVAL);
}

int pcim_set_mwi(struct pci_dev *dev)
{
	return pci_set_mwi(dev);
}

int pcie_set_readrq(struct pci_dev *dev, int rq)
{
	return 0;
}

int pci_reset_bus(struct pci_dev *dev)
{
	return -ENOSYS;
}

int pci_status_get_and_clear_errors(struct pci_dev *dev)
{
	return 0;
}

unsigned int lx_pci_index(const struct pci_dev *dev)
{
	return index_of(dev);
}
