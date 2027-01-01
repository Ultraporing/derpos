// The parts of the PCI core only NVIDIA's modules use.
#include <linux/delay.h>
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/vgaarb.h>
#include "nv.h"
#include "../emul/lx_pci.h"

void lx_devres_release_all(struct device *dev);

int pci_bus_read_config_dword(struct pci_bus *bus, unsigned int devfn, int where, u32 *value)
{
	struct dk_pci found;
	unsigned int index;

	*value = ~0;
	if (where < 0 || where > 4092 || where & 3)
		return PCIBIOS_BAD_REGISTER_NUMBER;
	for (index = 0; !dk_pci_get(index, &found); index++)
		if (found.bus == bus->number && found.devfn == devfn) {
			*value = dk_pci_read(index, where);
			return 0;
		}
	return PCIBIOS_DEVICE_NOT_FOUND;
}
EXPORT_SYMBOL(pci_bus_read_config_dword);

// one host bridge that translates nothing: no window has an offset
struct pci_host_bridge *pci_find_host_bridge(struct pci_bus *bus)
{
	static struct pci_host_bridge bridge;

	if (!bridge.windows.next) {
		INIT_LIST_HEAD(&bridge.windows);
		bridge.bus = bus;
	}
	return &bridge;
}
EXPORT_SYMBOL(pci_find_host_bridge);

void pcibios_resource_to_bus(struct pci_bus *bus, struct pci_bus_region *region, struct resource *resource)
{
	region->start = resource->start;
	region->end = resource->end;
}
EXPORT_SYMBOL(pcibios_resource_to_bus);

u16 pci_find_dvsec_capability(struct pci_dev *dev, u16 vendor, u16 dvsec)
{
	unsigned int index = lx_pci_index(dev), at = 0x100, left = 48;

	while (at >= 0x100 && at <= 0xff0 && left--) {
		u32 header = dk_pci_read(index, at);

		if (header == 0 || header == ~0U)
			break;
		if ((header & 0xffff) == PCI_EXT_CAP_ID_DVSEC && (dk_pci_read(index, at + 4) & 0xffff) == vendor &&
		    (dk_pci_read(index, at + 8) & 0xffff) == dvsec)
			return at;
		at = header >> 20 & 0xffc;
	}
	return 0;
}
EXPORT_SYMBOL(pci_find_dvsec_capability);

int pcie_reset_flr(struct pci_dev *dev, bool probe)
{
	unsigned int index = lx_pci_index(dev), at = dev->pcie_cap, tries;
	u16 status, control;
	u32 id;

	if (!at || !(dk_pci_read(index, at + PCI_EXP_DEVCAP) & PCI_EXP_DEVCAP_FLR))
		return -ENOTTY;
	if (probe)
		return 0;
	// requests under way are waited for, up to a second
	for (tries = 0; tries < 100; tries++) {
		pci_read_config_word(dev, at + PCI_EXP_DEVSTA, &status);
		if (!(status & PCI_EXP_DEVSTA_TRPND))
			break;
		msleep(10);
	}
	pci_read_config_word(dev, at + PCI_EXP_DEVCTL, &control);
	pci_write_config_word(dev, at + PCI_EXP_DEVCTL, control | PCI_EXP_DEVCTL_BCR_FLR);
	msleep(100);
	for (tries = 0; tries < 100; tries++) {
		id = dk_pci_read(index, PCI_VENDOR_ID);
		if ((id & 0xffff) != 0xffff)
			return 0;
		msleep(10);
	}
	return -ENOTTY;
}
EXPORT_SYMBOL(pcie_reset_flr);

void pci_stop_and_remove_bus_device(struct pci_dev *dev)
{
	if (!dev->driver)
		return;
	if (dev->driver->remove)
		dev->driver->remove(dev);
	lx_devres_release_all(&dev->dev);
	dev->driver = NULL;
	dev->dev.driver = NULL;
}
EXPORT_SYMBOL(pci_stop_and_remove_bus_device);

// Linux without a VGA arbiter does nothing here either: DerpOS uses no legacy VGA ports
void vga_set_legacy_decoding(struct pci_dev *dev, unsigned int decodes)
{
}
EXPORT_SYMBOL(vga_set_legacy_decoding);
