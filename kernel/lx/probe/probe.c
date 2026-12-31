// The smallest real PCI driver: takes the e1000, maps its registers and reads the status register.
#include <linux/module.h>
#include <linux/pci.h>
#include "helpers_test.h"
#include "phylink_test.h"
#include "lan_test.h"
#include "threads_test.h"

static int probe_one(struct pci_dev *dev, const struct pci_device_id *id)
{
	void __iomem *registers;

	registers = ioremap(pci_resource_start(dev, 0), pci_resource_len(dev, 0));
	if (!registers)
		return -ENOMEM;
	pr_info("probe: %04x:%04x status %08x\n", dev->vendor, dev->device, readl(registers + 8));
	iounmap(registers);
	// a warning must be reported and not stop the system
	WARN_ON(1);
	test_helpers();
	test_own_phylink();
	test_own_lan();
	test_threads();
	return 0;
}

static const struct pci_device_id ids[] = {
	{ PCI_DEVICE(0x8086, 0x100e) },
	{ }
};

static struct pci_driver probe_driver = {
	.name = "probe",
	.id_table = ids,
	.probe = probe_one,
};

module_pci_driver(probe_driver);
MODULE_DESCRIPTION("DerpOS driver layer probe");
MODULE_LICENSE("GPL");
