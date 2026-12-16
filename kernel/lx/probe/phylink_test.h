// The layer's PHY and phylink code, on a made-up PHY: no emulated card uses them.
#include <linux/etherdevice.h>
#include <linux/mii.h>
#include <linux/netdevice.h>
#include <linux/phy.h>
#include <linux/phylink.h>

void lx_phy_run(void); // the emulation layer's: polls the PHYs when due

static u16 fake[32];
static int ups, downs, speed_up, duplex_up;

// a PHY that is not Realtek's, at address 5 only
static int fake_read(struct mii_bus *bus, int addr, int reg)
{
	return addr == 5 ? fake[reg] : 0xffff;
}

static int fake_write(struct mii_bus *bus, int addr, int reg, u16 value)
{
	if (addr == 5 && reg != MII_BMSR && reg != MII_PHYSID1 && reg != MII_PHYSID2)
		fake[reg] = value;
	return 0;
}

static void fake_config(struct phylink_config *config, unsigned int mode, const struct phylink_link_state *state) { }

static void fake_up(struct phylink_config *config, struct phy_device *phy, unsigned int mode, phy_interface_t interface,
		    int speed, int duplex, bool tx_pause, bool rx_pause)
{
	ups++;
	speed_up = speed;
	duplex_up = duplex;
}

static void fake_down(struct phylink_config *config, unsigned int mode, phy_interface_t interface)
{
	downs++;
}

static const struct phylink_mac_ops fake_mac = {
	.mac_config = fake_config,
	.mac_link_up = fake_up,
	.mac_link_down = fake_down,
};

// 0, or the number of the step that went wrong
static int phylink_steps(struct net_device *dev, struct mii_bus *bus, struct phylink_config *config)
{
	struct phylink_link_state fixed = { .speed = SPEED_100, .duplex = DUPLEX_FULL };
	struct phylink *link = phylink_create(config, NULL, PHY_INTERFACE_MODE_GMII, &fake_mac);
	struct phy_device *phy = phy_find_first(bus);
	int failed = 0;

	if (IS_ERR(link))
		return 1;
	if (!phy || phy->mdio.addr != 5)
		failed = 2;
	else if (phylink_connect_phy(link, phy))
		failed = 3;
	if (!failed) {
		phylink_start(link);
		lx_phy_run();
		if (ups != 1 || speed_up != SPEED_1000 || duplex_up != DUPLEX_FULL || !netif_carrier_ok(dev))
			failed = 4;
		else if (!(fake[MII_CTRL1000] & ADVERTISE_1000FULL) || !(fake[MII_ADVERTISE] & ADVERTISE_100FULL))
			failed = 5;
	}
	if (!failed) {
		fake[MII_STAT1000] = 0; // the partner now does 100 Mbit/s only
		phylink_mac_change(link, true);
		lx_phy_run();
		if (ups != 2 || downs != 1 || speed_up != SPEED_100)
			failed = 6;
	}
	if (!failed) {
		phylink_stop(link);
		if (downs != 2 || netif_carrier_ok(dev))
			failed = 7;
	}
	phylink_stop(link);
	phylink_disconnect_phy(link);
	if (!failed) {
		if (phylink_set_fixed_link(link, &fixed))
			failed = 8;
		phylink_start(link);
		lx_phy_run();
		if (!failed && (ups != 3 || speed_up != SPEED_100 || !netif_carrier_ok(dev)))
			failed = 9;
		phylink_stop(link);
	}
	phylink_destroy(link);
	return failed;
}

// The Realtek PHY the way r8169 drives it, without phylink: address 0 only, register 31 selects the page, the speed is in
// register 0x12 of page 0xa43. The standard registers say nothing, so reading those instead would give 10 half.
static u16 page, paged_speed;
static int calls;

static int realtek_read(struct mii_bus *bus, int addr, int reg)
{
	if (addr)
		return 0xffff;
	if (reg == 31)
		return page;
	if (page == 0xa43 && reg == 0x12)
		return paged_speed;
	return page ? 0 : fake[reg];
}

static int realtek_write(struct mii_bus *bus, int addr, int reg, u16 value)
{
	if (!addr && reg == 31)
		page = value;
	else if (!addr && !page)
		fake[reg] = value;
	return 0;
}

static void realtek_link(struct net_device *dev)
{
	calls++;
}

static int realtek_steps(struct net_device *dev, struct mii_bus *bus)
{
	struct phy_device *phy = mdiobus_get_phy(bus, 0);
	int failed = 0;

	if (!phy || mdiobus_get_phy(bus, 1))
		return 11;
	if (phy_connect_direct(dev, phy, realtek_link, PHY_INTERFACE_MODE_INTERNAL))
		return 12;
	phy_start(phy);
	lx_phy_run();
	if (calls != 1 || !phy->link || phy->speed != SPEED_2500 || phy->duplex != DUPLEX_FULL || page)
		failed = 13;
	phy_stop(phy);
	phy_disconnect(phy);
	return failed;
}

static int test_own_realtek(struct net_device *dev)
{
	struct mii_bus *bus = mdiobus_alloc();
	int failed = 10;

	memset(fake, 0, sizeof(fake));
	fake[MII_PHYSID1] = 0x001c;
	fake[MII_PHYSID2] = 0xc800;
	fake[MII_BMSR] = BMSR_LSTATUS | BMSR_ANEGCOMPLETE;
	page = 0;
	paged_speed = 0x0218; // 2.5 Gbit/s, full duplex
	calls = 0;
	if (!bus)
		return failed;
	bus->name = "probe";
	bus->read = realtek_read;
	bus->write = realtek_write;
	bus->phy_mask = GENMASK(31, 1);
	if (!mdiobus_register(bus)) {
		failed = realtek_steps(dev, bus);
		mdiobus_unregister(bus);
	}
	mdiobus_free(bus);
	return failed;
}

static void test_own_phylink(void)
{
	static struct phylink_config config;
	struct net_device *dev = alloc_etherdev(0);
	struct mii_bus *bus = mdiobus_alloc();
	int failed = -1;

	ups = downs = 0;
	memset(fake, 0, sizeof(fake));
	fake[MII_PHYSID1] = 0x0141;
	fake[MII_PHYSID2] = 0x0cc2;
	fake[MII_BMSR] = BMSR_LSTATUS | BMSR_ANEGCOMPLETE;
	fake[MII_LPA] = LPA_100FULL | LPA_100HALF | LPA_10FULL | LPA_10HALF;
	fake[MII_STAT1000] = LPA_1000FULL;
	if (dev && bus) {
		config.dev = &dev->dev;
		config.type = PHYLINK_NETDEV;
		config.mac_capabilities = MAC_10 | MAC_100 | MAC_1000FD;
		bus->name = "probe";
		bus->read = fake_read;
		bus->write = fake_write;
		if (!mdiobus_register(bus)) {
			failed = phylink_steps(dev, bus, &config);
			mdiobus_unregister(bus);
		}
	}
	if (bus)
		mdiobus_free(bus);
	if (!failed)
		failed = test_own_realtek(dev);
	if (dev)
		free_netdev(dev);
	if (failed)
		pr_info("probe: phylink FAILED at step %d\n", failed);
	else
		pr_info("probe: phylink ok\n");
}
