// A small replacement for the Linux PHY library: the PHYs on a bus the driver provides, polled for their link instead of
// interrupts. Autonegotiation is the PHY's own. Drivers that use phylink are served by phylink.c on top of this.
#include <linux/module.h>
#include <linux/phy.h>
#include <linux/mii.h>
#include <linux/netdevice.h>
#include <linux/slab.h>
#include "derp.h"
#include "mdio.h"

static struct phy_driver generic_driver = { .name = "DerpOS generic PHY" };
static struct phy_device *attached[DK_NET_DEVICES]; // one for each device that can be open
static unsigned long last_poll;

struct mii_bus *devm_mdiobus_alloc_size(struct device *dev, int size)
{
	struct mii_bus *bus = kzalloc(sizeof(*bus) + size, GFP_KERNEL);

	if (bus) {
		mutex_init(&bus->mdio_lock);
		if (size)
			bus->priv = (void *)(bus + 1);
	}
	return bus;
}

int mdiobus_read(struct mii_bus *bus, int addr, u32 reg)
{
	return bus->read ? bus->read(bus, addr, reg) : -EOPNOTSUPP;
}

int mdiobus_write(struct mii_bus *bus, int addr, u32 reg, u16 value)
{
	return bus->write ? bus->write(bus, addr, reg, value) : -EOPNOTSUPP;
}

int __mdiobus_write(struct mii_bus *bus, int addr, u32 reg, u16 value)
{
	return mdiobus_write(bus, addr, reg, value);
}

// one PHY per address the bus does not mask; an address nobody answers on reads as all ones
int __devm_mdiobus_register(struct device *dev, struct mii_bus *bus, struct module *owner)
{
	struct phy_device *phy;
	int addr, high, low;
	u32 id;

	for (addr = 0; addr < PHY_MAX_ADDR; addr++) {
		if (bus->phy_mask & BIT(addr))
			continue;
		high = mdiobus_read(bus, addr, MII_PHYSID1);
		low = mdiobus_read(bus, addr, MII_PHYSID2);
		if (high < 0 || low < 0)
			continue;
		id = (u32)high << 16 | low;
		if ((id & 0x1fffffff) == 0x1fffffff)
			continue;
		phy = kzalloc(sizeof(*phy), GFP_KERNEL);
		if (!phy)
			return -ENOMEM;
		mutex_init(&phy->lock);
		phy->mdio.bus = bus;
		phy->mdio.addr = addr;
		phy->phy_id = id;
		phy->drv = &generic_driver;
		phy->speed = SPEED_UNKNOWN;
		phy->duplex = DUPLEX_UNKNOWN;
		phy->autoneg = AUTONEG_ENABLE;
		phy->interface = PHY_INTERFACE_MODE_GMII;
		bus->mdio_map[addr] = &phy->mdio;
	}
	bus->state = MDIOBUS_REGISTERED;
	lx_mdio_add(bus);
	return 0;
}

struct phy_device *mdiobus_get_phy(struct mii_bus *bus, int addr)
{
	if (addr < 0 || addr >= PHY_MAX_ADDR || !bus->mdio_map[addr])
		return NULL;
	return container_of(bus->mdio_map[addr], struct phy_device, mdio);
}

static bool realtek(const struct phy_device *phy)
{
	return phy->phy_id >> 16 == 0x001c;
}

static int read(struct phy_device *phy, u32 reg)
{
	return mdiobus_read(phy->mdio.bus, phy->mdio.addr, reg);
}

static int write(struct phy_device *phy, u32 reg, u16 value)
{
	return mdiobus_write(phy->mdio.bus, phy->mdio.addr, reg, value);
}

int phy_modify(struct phy_device *phy, u32 reg, u16 mask, u16 set)
{
	int old = read(phy, reg);

	if (old < 0)
		return old;
	return write(phy, reg, (old & ~mask) | set);
}

int __phy_modify_mmd(struct phy_device *phy, int devad, u32 reg, u16 mask, u16 set);
static int mmd_address(struct phy_device *phy, int devad, u32 reg)
{
	write(phy, MII_MMD_CTRL, devad);
	write(phy, MII_MMD_DATA, reg);
	return write(phy, MII_MMD_CTRL, MII_MMD_CTRL_NOINCR | devad);
}

int __phy_write_mmd(struct phy_device *phy, int devad, u32 reg, u16 value)
{
	mmd_address(phy, devad, reg);
	return write(phy, MII_MMD_DATA, value);
}

int __phy_modify_mmd(struct phy_device *phy, int devad, u32 reg, u16 mask, u16 set)
{
	int old;

	mmd_address(phy, devad, reg);
	old = read(phy, MII_MMD_DATA);
	if (old < 0)
		return old;
	return write(phy, MII_MMD_DATA, (old & ~mask) | set);
}

int phy_write_mmd(struct phy_device *phy, int devad, u32 reg, u16 value)
{
	return __phy_write_mmd(phy, devad, reg, value);
}

int phy_modify_mmd(struct phy_device *phy, int devad, u32 reg, u16 mask, u16 set)
{
	return __phy_modify_mmd(phy, devad, reg, mask, set);
}

int __phy_modify(struct phy_device *phy, u32 reg, u16 mask, u16 set)
{
	return phy_modify(phy, reg, mask, set);
}

// the pages of the Realtek PHY: register 31 selects one
int phy_select_page(struct phy_device *phy, int page)
{
	int old = read(phy, 31);

	write(phy, 31, page);
	return old;
}

int phy_restore_page(struct phy_device *phy, int old, int ret)
{
	if (old >= 0)
		write(phy, 31, old);
	return ret;
}

int phy_read_paged(struct phy_device *phy, int page, u32 reg)
{
	int old = phy_select_page(phy, page), value = read(phy, reg);

	return phy_restore_page(phy, old, value);
}

int phy_write_paged(struct phy_device *phy, int page, u32 reg, u16 value)
{
	int old = phy_select_page(phy, page), ret = write(phy, reg, value);

	return phy_restore_page(phy, old, ret);
}

int phy_modify_paged(struct phy_device *phy, int page, u32 reg, u16 mask, u16 set)
{
	int old = phy_select_page(phy, page), ret = phy_modify(phy, reg, mask, set);

	return phy_restore_page(phy, old, ret);
}


int genphy_soft_reset(struct phy_device *phy)
{
	int i;

	write(phy, MII_BMCR, BMCR_RESET);
	for (i = 0; i < 50; i++) {
		msleep(10);
		if (!(read(phy, MII_BMCR) & BMCR_RESET))
			return 0;
	}
	return -ETIMEDOUT;
}

int phy_init_hw(struct phy_device *phy)
{
	return 0;
}

int phy_resume(struct phy_device *phy)
{
	return phy_modify(phy, MII_BMCR, BMCR_PDOWN, 0);
}

int phy_suspend(struct phy_device *phy)
{
	return 0;
}

static u16 advertised(const struct phy_device *phy, int bit, u16 value)
{
	return linkmode_test_bit(bit, phy->advertising) ? value : 0;
}

// advertise everything the PHY can, 2.5 Gbit/s included, and let it negotiate. A phylink MAC may not do every speed:
// then exactly the modes left in phy->advertising.
int phy_start_aneg(struct phy_device *phy)
{
	u16 slow = ADVERTISE_10HALF | ADVERTISE_10FULL | ADVERTISE_100HALF | ADVERTISE_100FULL;
	u16 gigabit = ADVERTISE_1000FULL;

	if (phy->phylink) {
		slow = advertised(phy, ETHTOOL_LINK_MODE_10baseT_Half_BIT, ADVERTISE_10HALF) |
		       advertised(phy, ETHTOOL_LINK_MODE_10baseT_Full_BIT, ADVERTISE_10FULL) |
		       advertised(phy, ETHTOOL_LINK_MODE_100baseT_Half_BIT, ADVERTISE_100HALF) |
		       advertised(phy, ETHTOOL_LINK_MODE_100baseT_Full_BIT, ADVERTISE_100FULL);
		gigabit = advertised(phy, ETHTOOL_LINK_MODE_1000baseT_Full_BIT, ADVERTISE_1000FULL);
		phy_modify(phy, MII_ADVERTISE, ADVERTISE_ALL, slow);
		phy_modify(phy, MII_CTRL1000, ADVERTISE_1000FULL | ADVERTISE_1000HALF, gigabit);
	} else {
		phy_modify(phy, MII_ADVERTISE, 0, slow);
		phy_modify(phy, MII_CTRL1000, 0, gigabit);
	}
	// 2.5 Gbit/s is only read back from a Realtek PHY (see poll)
	if (realtek(phy))
		phy_modify_mmd(phy, MDIO_MMD_AN, MDIO_AN_10GBT_CTRL, MDIO_AN_10GBT_CTRL_ADV2_5G,
			       !phy->phylink || linkmode_test_bit(ETHTOOL_LINK_MODE_2500baseT_Full_BIT, phy->advertising) ?
				       MDIO_AN_10GBT_CTRL_ADV2_5G : 0);
	return phy_modify(phy, MII_BMCR, 0, BMCR_ANENABLE | BMCR_ANRESTART);
}

void phy_start(struct phy_device *phy)
{
	phy->state = PHY_UP;
	phy_start_aneg(phy);
	last_poll = 0;
}

void phy_stop(struct phy_device *phy)
{
	phy->state = PHY_HALTED;
}

int phy_connect_direct(struct net_device *dev, struct phy_device *phy, void (*handler)(struct net_device *),
		       phy_interface_t interface)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(attached) && attached[i]; i++)
		;
	if (i == ARRAY_SIZE(attached))
		return -EBUSY;
	phy->attached_dev = dev;
	phy->adjust_link = handler;
	dev->phydev = phy;
	linkmode_zero(phy->supported);
	linkmode_set_bit(ETHTOOL_LINK_MODE_10baseT_Half_BIT, phy->supported);
	linkmode_set_bit(ETHTOOL_LINK_MODE_10baseT_Full_BIT, phy->supported);
	linkmode_set_bit(ETHTOOL_LINK_MODE_100baseT_Half_BIT, phy->supported);
	linkmode_set_bit(ETHTOOL_LINK_MODE_100baseT_Full_BIT, phy->supported);
	linkmode_set_bit(ETHTOOL_LINK_MODE_1000baseT_Full_BIT, phy->supported);
	linkmode_set_bit(ETHTOOL_LINK_MODE_2500baseT_Full_BIT, phy->supported);
	linkmode_set_bit(ETHTOOL_LINK_MODE_Autoneg_BIT, phy->supported);
	linkmode_copy(phy->advertising, phy->supported);
	phy->interface = interface;
	phy->link = 0;
	attached[i] = phy;
	return 0;
}

void phy_disconnect(struct phy_device *phy)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(attached); i++)
		if (attached[i] == phy)
			attached[i] = NULL;
	phy->attached_dev = NULL;
	phy->adjust_link = NULL;
}

// speed and duplex as the Realtek PHY reports them in its status register (page 0xa43, 0x12)
static void realtek_speed(struct phy_device *phy, int *speed, int *duplex)
{
	int status = phy_read_paged(phy, 0xa43, 0x12);

	*duplex = status & 0x0008 ? DUPLEX_FULL : DUPLEX_HALF;
	switch (status & 0x0630) {
	case 0x0000: *speed = SPEED_10; break;
	case 0x0010: *speed = SPEED_100; break;
	case 0x0020: *speed = SPEED_1000; break;
	case 0x0210: *speed = SPEED_2500; break;
	case 0x0220: *speed = SPEED_5000; break;
	default: *speed = SPEED_1000; break;
	}
}

// the same from the registers every PHY has: the best mode both ends advertise, or the forced one
static void standard_speed(struct phy_device *phy, int *speed, int *duplex)
{
	int control = read(phy, MII_BMCR), common;

	if (!(control & BMCR_ANENABLE)) {
		*speed = control & BMCR_SPEED1000 ? SPEED_1000 : control & BMCR_SPEED100 ? SPEED_100 : SPEED_10;
		*duplex = control & BMCR_FULLDPLX ? DUPLEX_FULL : DUPLEX_HALF;
		return;
	}
	// the partner's gigabit bits sit two places above the own ones
	common = read(phy, MII_CTRL1000) & (read(phy, MII_STAT1000) >> 2);
	if (common > 0 && common & (ADVERTISE_1000FULL | ADVERTISE_1000HALF)) {
		*speed = SPEED_1000;
		*duplex = common & ADVERTISE_1000FULL ? DUPLEX_FULL : DUPLEX_HALF;
		return;
	}
	common = read(phy, MII_ADVERTISE) & read(phy, MII_LPA);
	*speed = common & (LPA_100FULL | LPA_100HALF) ? SPEED_100 : SPEED_10;
	*duplex = common & LPA_100FULL || (!(common & LPA_100HALF) && common & LPA_10FULL) ? DUPLEX_FULL : DUPLEX_HALF;
}

static void poll(struct phy_device *phy)
{
	int link;
	int speed = SPEED_UNKNOWN, duplex = DUPLEX_UNKNOWN;

	if (realtek(phy))
		phy_select_page(phy, 0);
	read(phy, MII_BMSR);
	link = read(phy, MII_BMSR) & BMSR_LSTATUS;
	if (link) {
		if (realtek(phy))
			realtek_speed(phy, &speed, &duplex);
		else
			standard_speed(phy, &speed, &duplex);
	}
	if (!!link != phy->link || speed != phy->speed) {
		phy->link = !!link;
		phy->speed = speed;
		phy->duplex = duplex;
		if (phy->phylink)
			lx_phylink_change(phy->phylink, phy);
		else if (phy->adjust_link)
			phy->adjust_link(phy->attached_dev);
	}
}

void lx_phy_run(void)
{
	bool due = time_after_eq(jiffies, last_poll);
	int i;

	lx_phylink_run();
	if (!due)
		return;
	last_poll = jiffies + HZ / 2;
	for (i = 0; i < ARRAY_SIZE(attached); i++)
		if (attached[i] && attached[i]->state == PHY_UP)
			poll(attached[i]);
}

void phy_mac_interrupt(struct phy_device *phy)
{
	last_poll = 0;
}

void phy_print_status(struct phy_device *phy)
{
	pr_info("derp: link %s, %d Mbit/s\n", phy->link ? "up" : "down", phy->link ? phy->speed : 0);
}

void phy_attached_info(struct phy_device *phy)
{
}

void phy_set_max_speed(struct phy_device *phy, u32 max)
{
	(void)max;
}

int phy_speed_down(struct phy_device *phy, bool sync)
{
	return 0;
}

int phy_speed_up(struct phy_device *phy)
{
	return 0;
}

void phy_support_asym_pause(struct phy_device *phy)
{
}

void phy_set_asym_pause(struct phy_device *phy, bool rx, bool tx)
{
}

void phy_get_pause(struct phy_device *phy, bool *tx, bool *rx)
{
	*tx = *rx = false;
}

void phy_support_eee(struct phy_device *phy)
{
}

void phy_disable_eee(struct phy_device *phy)
{
	(void)phy;
}

int phy_ethtool_get_eee(struct phy_device *phy, struct ethtool_keee *data)
{
	return -EOPNOTSUPP;
}

int phy_ethtool_set_eee(struct phy_device *phy, struct ethtool_keee *data)
{
	return -EOPNOTSUPP;
}

int phy_ethtool_nway_reset(struct net_device *dev)
{
	return dev->phydev ? phy_start_aneg(dev->phydev) : -ENODEV;
}

int phy_ethtool_get_link_ksettings(struct net_device *dev, struct ethtool_link_ksettings *cmd)
{
	return -EOPNOTSUPP;
}

int phy_ethtool_set_link_ksettings(struct net_device *dev, const struct ethtool_link_ksettings *cmd)
{
	return -EOPNOTSUPP;
}

int phy_do_ioctl_running(struct net_device *dev, struct ifreq *ifr, int cmd)
{
	return -EOPNOTSUPP;
}


int genphy_restart_aneg(struct phy_device *phy)
{
	return phy_modify(phy, MII_BMCR, BMCR_ISOLATE, BMCR_ANENABLE | BMCR_ANRESTART);
}

// for drivers that keep their own copy of the link: the state as the registers have it now
int genphy_read_status(struct phy_device *phy)
{
	int speed = SPEED_UNKNOWN, duplex = DUPLEX_UNKNOWN, status;

	read(phy, MII_BMSR); // the link bit holds a past drop until it is read once
	status = read(phy, MII_BMSR);
	if (status < 0)
		return status;
	phy->link = !!(status & BMSR_LSTATUS);
	if (phy->link)
		standard_speed(phy, &speed, &duplex);
	phy->speed = speed;
	phy->duplex = duplex;
	phy->pause = 0;
	phy->asym_pause = 0;
	return 0;
}
