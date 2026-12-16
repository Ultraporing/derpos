// Batch 18: what the HiSilicon HNS3 framework (compiled in) still needs.
#include <linux/pci.h>
#include <linux/bitmap.h>

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

LX(const struct pci_device_id *, pci_match_id, (const struct pci_device_id *ids, struct pci_dev *dev))
{
	for (; ids && (ids->vendor || ids->subvendor || ids->class_mask); ids++) {
		if ((ids->vendor == PCI_ANY_ID || ids->vendor == dev->vendor) &&
		    (ids->device == PCI_ANY_ID || ids->device == dev->device) &&
		    (ids->subvendor == PCI_ANY_ID || ids->subvendor == dev->subsystem_vendor) &&
		    (ids->subdevice == PCI_ANY_ID || ids->subdevice == dev->subsystem_device) &&
		    !((ids->class ^ dev->class) & ids->class_mask))
			return ids;
	}
	return NULL;
}

LX(void, bitmap_from_arr32, (unsigned long *bitmap, const u32 *buf, unsigned int nbits))
{
	unsigned int i;

	for (i = 0; i < DIV_ROUND_UP(nbits, 32); i++) {
		if (!(i % 2))
			bitmap[i / 2] = 0;
		bitmap[i / 2] |= (unsigned long)buf[i] << (32 * (i % 2));
	}
	if (nbits % BITS_PER_LONG)
		bitmap[nbits / BITS_PER_LONG] &= (1UL << (nbits % BITS_PER_LONG)) - 1;
}
