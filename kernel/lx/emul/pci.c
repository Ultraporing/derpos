// The PCI core, as far as drivers need it: matching, the device structure, register mapping.
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/io.h>
#include "derp.h"

static bool matches(const struct pci_device_id *id, const struct dk_pci *found)
{
	return (id->vendor == PCI_ANY_ID || id->vendor == found->vendor) &&
	       (id->device == PCI_ANY_ID || id->device == found->device) &&
	       (id->subvendor == PCI_ANY_ID || id->subvendor == found->sub_vendor) &&
	       (id->subdevice == PCI_ANY_ID || id->subdevice == found->sub_device) &&
	       !((id->class ^ found->class_code) & id->class_mask);
}

static struct pci_dev *new_device(unsigned int index, const struct dk_pci *found)
{
	struct pci_dev *dev = dk_alloc(sizeof(*dev));
	unsigned int bar;

	if (!dev)
		return NULL;
	dev->vendor = found->vendor;
	dev->device = found->device;
	dev->subsystem_vendor = found->sub_vendor;
	dev->subsystem_device = found->sub_device;
	dev->class = found->class_code;
	dev->revision = found->revision;
	dev->devfn = found->devfn;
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
	return dev;
}

int __pci_register_driver(struct pci_driver *driver, struct module *owner, const char *name)
{
	struct dk_pci found;
	unsigned int index;

	for (index = 0; !dk_pci_get(index, &found); index++) {
		const struct pci_device_id *id;

		for (id = driver->id_table; id->vendor || id->subvendor || id->class_mask; id++) {
			struct pci_dev *dev;

			if (!matches(id, &found))
				continue;
			dev = new_device(index, &found);
			if (!dev)
				return -ENOMEM;
			dev->driver = driver;
			// a device the driver does not take is not an error of the registration
			if (driver->probe(dev, id))
				dk_free(dev);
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

MODULE_DESCRIPTION("DerpOS: Linux driver interfaces");
MODULE_LICENSE("GPL");
