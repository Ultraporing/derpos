// What a graphics driver asks of PCI beyond the network drivers: the link, the expansion ROM, the saved configuration,
// devices by class. Configuration space is read through DerpOS; nothing above the device itself (bridges) is known.
#include <linux/pci.h>
#include <linux/slab.h>
#include "derp.h"
#include "lx_pci.h"

// ---- the link: from the device's own PCI Express capability
static u32 express(const struct pci_dev *dev, unsigned int offset)
{
	u32 value = 0;

	if (dev->pcie_cap)
		pci_read_config_dword(dev, dev->pcie_cap + offset, &value);
	return value;
}

static enum pci_bus_speed speed_of(unsigned int code)
{
	static const enum pci_bus_speed speeds[] = { PCI_SPEED_UNKNOWN, PCIE_SPEED_2_5GT, PCIE_SPEED_5_0GT,
						     PCIE_SPEED_8_0GT,  PCIE_SPEED_16_0GT, PCIE_SPEED_32_0GT,
						     PCIE_SPEED_64_0GT };

	return code < ARRAY_SIZE(speeds) ? speeds[code] : PCI_SPEED_UNKNOWN;
}

int pcie_get_mps(struct pci_dev *dev)
{
	return dev->pcie_cap ? 128 << (express(dev, PCI_EXP_DEVCTL) >> 5 & 7) : -EINVAL;
}

enum pci_bus_speed pcie_get_speed_cap(struct pci_dev *dev)
{
	u32 cap2 = express(dev, PCI_EXP_LNKCAP2) >> 1 & 0x7f;

	// the supported speeds vector of newer devices, else the link capabilities' highest
	if (cap2)
		return speed_of(fls(cap2));
	return speed_of(express(dev, PCI_EXP_LNKCAP) & PCI_EXP_LNKCAP_SLS);
}

enum pcie_link_width pcie_get_width_cap(struct pci_dev *dev)
{
	u32 width = (express(dev, PCI_EXP_LNKCAP) & PCI_EXP_LNKCAP_MLW) >> 4;

	return width ? width : PCIE_LNK_WIDTH_UNKNOWN;
}

// the device's own link as it is now; bridges above it are not looked at
u32 pcie_bandwidth_available(struct pci_dev *dev, struct pci_dev **limiting_dev, enum pci_bus_speed *speed,
			     enum pcie_link_width *width)
{
	u32 status = express(dev, PCI_EXP_LNKCTL) >> 16;
	enum pci_bus_speed now = speed_of(status & PCI_EXP_LNKSTA_CLS);
	enum pcie_link_width lanes = (status & PCI_EXP_LNKSTA_NLW) >> PCI_EXP_LNKSTA_NLW_SHIFT;
	static const u32 mbit[] = { 0, 2000, 4000, 7877, 15754, 31508, 63015 };
	unsigned int code = status & PCI_EXP_LNKSTA_CLS;

	if (limiting_dev)
		*limiting_dev = dev;
	if (speed)
		*speed = now;
	if (width)
		*width = lanes;
	return code < ARRAY_SIZE(mbit) ? mbit[code] * lanes : 0;
}

bool pcie_aspm_enabled(struct pci_dev *dev)
{
	return express(dev, PCI_EXP_LNKCTL) & PCI_EXP_LNKCTL_ASPMC;
}

// Atomic operations towards memory need every bridge on the way to forward them, which is not looked at.
int pci_enable_atomic_ops_to_root(struct pci_dev *dev, u32 cap_mask)
{
	return -EINVAL;
}

// ---- resizable BARs: the bridge windows above the device are the firmware's, so no BAR can grow
u32 pci_rebar_get_possible_sizes(struct pci_dev *dev, int bar)
{
	return 0;
}

int pci_resize_resource(struct pci_dev *dev, int resource, int size, int exclude_bars)
{
	return -EOPNOTSUPP;
}

int pci_release_resource(struct pci_dev *dev, int resource)
{
	pr_warn("derp: a driver gives a BAR back; it stays where the firmware put it\n");
	return -EOPNOTSUPP;
}

void pci_assign_unassigned_bus_resources(struct pci_bus *bus)
{
}

// no windows of a bus are known
struct resource *pci_bus_resource_n(const struct pci_bus *bus, int n)
{
	return NULL;
}

// ---- the expansion ROM, where the firmware gave it an address
void __iomem *pci_map_rom(struct pci_dev *dev, size_t *size)
{
	unsigned int index = lx_pci_index(dev);
	u32 rom = dk_pci_read(index, PCI_ROM_ADDRESS), mask, address;
	u16 command;

	*size = 0;
	address = rom & PCI_ROM_ADDRESS_MASK;
	if (!address)
		return NULL;
	// the size: the bits that can be written, with decoding off
	dk_pci_write(index, PCI_ROM_ADDRESS, PCI_ROM_ADDRESS_MASK);
	mask = dk_pci_read(index, PCI_ROM_ADDRESS) & PCI_ROM_ADDRESS_MASK;
	dk_pci_write(index, PCI_ROM_ADDRESS, address | PCI_ROM_ADDRESS_ENABLE);
	if (!mask)
		return NULL;
	pci_read_config_word(dev, PCI_COMMAND, &command);
	pci_write_config_word(dev, PCI_COMMAND, command | PCI_COMMAND_MEMORY);
	*size = ~mask + 1;
	return ioremap(address, *size);
}

void pci_unmap_rom(struct pci_dev *dev, void __iomem *rom)
{
	unsigned int index = lx_pci_index(dev);

	dk_pci_write(index, PCI_ROM_ADDRESS, dk_pci_read(index, PCI_ROM_ADDRESS) & ~PCI_ROM_ADDRESS_ENABLE);
}

// ---- the saved configuration: the header's 64 bytes, which a reset of the device clears
struct pci_saved_state {
	u32 header[16];
};

int pci_save_state(struct pci_dev *dev)
{
	unsigned int i;

	for (i = 0; i < 16; i++)
		dev->saved_config_space[i] = dk_pci_read(lx_pci_index(dev), 4 * i);
	dev->state_saved = true;
	return 0;
}

void pci_restore_state(struct pci_dev *dev)
{
	unsigned int i;

	if (!dev->state_saved)
		return;
	// the command register last, when the addresses are back
	for (i = 16; i-- > 0;)
		if (i != PCI_COMMAND / 4)
			dk_pci_write(lx_pci_index(dev), 4 * i, dev->saved_config_space[i]);
	dk_pci_write(lx_pci_index(dev), PCI_COMMAND, dev->saved_config_space[PCI_COMMAND / 4] & 0xffff);
	dev->state_saved = false;
}

struct pci_saved_state *pci_store_saved_state(struct pci_dev *dev)
{
	struct pci_saved_state *state;

	if (!dev->state_saved)
		return NULL;
	state = kmalloc(sizeof(*state), GFP_KERNEL);
	if (state)
		memcpy(state->header, dev->saved_config_space, sizeof(state->header));
	return state;
}

int pci_load_saved_state(struct pci_dev *dev, struct pci_saved_state *state)
{
	dev->state_saved = false;
	if (!state)
		return 0;
	memcpy(dev->saved_config_space, state->header, sizeof(state->header));
	dev->state_saved = true;
	return 0;
}

// ---- display devices and the arbiter of legacy VGA: one driver at a time has a card, so nothing to arbitrate
struct pci_dev *pci_get_class(unsigned int class, struct pci_dev *from)
{
	struct dk_pci found;
	unsigned int index = from ? lx_pci_index(from) + 1 : 0;

	for (; !dk_pci_get(index, &found); index++)
		if (found.class_code == class)
			return lx_pci_device(index, &found);
	return NULL;
}

// the display card the firmware drew on
struct pci_dev *vga_default_device(void)
{
	struct dk_pci found;
	int index = dk_boot_display();

	if (index < 0 || dk_pci_get(index, &found))
		return NULL;
	return lx_pci_device(index, &found);
}

int vga_client_register(struct pci_dev *dev, unsigned int (*set_decode)(struct pci_dev *dev, bool state))
{
	return 0;
}
