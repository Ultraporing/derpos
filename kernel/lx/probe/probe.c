// The smallest real PCI driver: takes the e1000, maps its registers and reads the status register.
#include <linux/module.h>
#include <linux/firmware.h>
#include <linux/pci.h>
#include <linux/dma-mapping.h>
#include <linux/gfp.h>
#include <linux/mm.h>
#include "helpers_test.h"
#include "phylink_test.h"
#include "lan_test.h"
#include "threads_test.h"

// more whole pages and more contiguous DMA memory than any fixed arena of a few MiB holds
static void test_memory(struct pci_dev *dev)
{
	struct page *pages[8];
	dma_addr_t handle;
	unsigned int i, ok = 0;
	u8 *memory;

	for (i = 0; i < ARRAY_SIZE(pages); i++) {
		pages[i] = alloc_pages(GFP_KERNEL, MAX_PAGE_ORDER);
		if (!pages[i])
			continue;
		memory = page_address(pages[i]);
		memory[0] = i;
		memory[(PAGE_SIZE << MAX_PAGE_ORDER) - 1] = i;
		ok += virt_to_page(memory + PAGE_SIZE) == pages[i] + 1 && compound_head(pages[i] + 1) == pages[i];
	}
	for (i = 0; i < ARRAY_SIZE(pages); i++)
		if (pages[i])
			__free_pages(pages[i], MAX_PAGE_ORDER);
	pr_info("probe: %u of 8 blocks of %lu KiB\n", ok, (PAGE_SIZE << MAX_PAGE_ORDER) / 1024);
	memory = dma_alloc_coherent(&dev->dev, SZ_32M, &handle, GFP_KERNEL);
	if (memory) {
		memory[SZ_32M - 1] = 1;
		pr_info("probe: 32 MiB of DMA memory %s 4 GiB\n", handle + SZ_32M <= SZ_4G ? "below" : "above");
		dma_free_coherent(&dev->dev, SZ_32M, memory, handle);
	} else {
		pr_info("probe: no 32 MiB of DMA memory\n");
	}
}

// request_firmware: a name DerpOS does not know is refused, the test file comes if the user installed it
static void test_firmware(struct device *dev)
{
	const struct firmware *fw;
	int unknown = request_firmware(&fw, "derptest/none.bin", dev);
	int error = request_firmware(&fw, "derptest/alias.bin", dev);

	pr_info("probe: firmware unknown %d, test file %d, %zu bytes, first %02x\n", unknown, error,
		error ? 0 : fw->size, error ? 0 : fw->data[0]);
	if (!error)
		release_firmware(fw);
}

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
	test_memory(dev);
	test_helpers();
	test_own_phylink();
	test_own_lan();
	test_threads();
	test_firmware(&dev->dev);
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
