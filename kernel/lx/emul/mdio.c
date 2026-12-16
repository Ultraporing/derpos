// The MDIO buses by name, for drivers that connect their PHY with "<bus>:<address>" (ax88172a).
#include <linux/module.h>
#include <linux/phy.h>
#include <linux/netdevice.h>
#include <linux/kstrtox.h>
#include "derp.h"
#include "mdio.h"

#define BUSES 16

static struct mii_bus *buses[BUSES];

// a bus that finds no room only cannot be named: its PHYs work as before
void lx_mdio_add(struct mii_bus *bus)
{
	lx_mdio_remove(bus);
	for (int i = 0; i < BUSES; i++)
		if (!buses[i]) {
			buses[i] = bus;
			return;
		}
}

void lx_mdio_remove(struct mii_bus *bus)
{
	for (int i = 0; i < BUSES; i++)
		if (buses[i] == bus)
			buses[i] = NULL;
}

// the PHY of a name like "asix-001:004:10" (the address is what follows the last colon, in hex)
static struct phy_device *find(const char *name)
{
	const char *colon = strrchr(name, ':');
	unsigned int address;

	if (!colon || kstrtouint(colon + 1, 16, &address) || address >= PHY_MAX_ADDR)
		return NULL;
	for (int i = 0; i < BUSES; i++)
		if (buses[i] && strlen(buses[i]->id) == colon - name && !strncmp(buses[i]->id, name, colon - name))
			return mdiobus_get_phy(buses[i], address);
	return NULL;
}

struct phy_device *phy_connect(struct net_device *dev, const char *bus_id, void (*handler)(struct net_device *),
			       phy_interface_t interface)
{
	struct phy_device *phy = find(bus_id);
	int error = phy ? phy_connect_direct(dev, phy, handler, interface) : -ENODEV;

	return error ? ERR_PTR(error) : phy;
}
