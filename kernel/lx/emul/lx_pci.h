// Between the files of the PCI layer (pci.c).
#pragma once
#include <linux/pci.h>
#include "derp.h"

unsigned int lx_pci_index(const struct pci_dev *dev);
// the pci_dev of the function at `index`, made on first use and kept (NULL: no memory)
struct pci_dev *lx_pci_device(unsigned int index, const struct dk_pci *found);
