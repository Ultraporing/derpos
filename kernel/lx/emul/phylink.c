// A small replacement for Linux's phylink, on top of phy.c: the MAC driver is told how to set itself up and when the link
// goes up or down, from the PHY it connected or from a fixed link. Not there: SFP cages, PCS (SerDes) links, in-band
// negotiation and pause frames. As in Linux, phylink switches the carrier; the MAC driver does not.
#include <linux/module.h>
#include <linux/netdevice.h>
#include <linux/phy.h>
#include <linux/phylink.h>
#include <linux/slab.h>
#include "derp.h"

struct phylink {
	struct phylink_config *config;
	const struct phylink_mac_ops *ops;
	struct net_device *netdev;
	struct phy_device *phy;
	struct phylink_link_state fixed;
	phy_interface_t interface;
	unsigned int mode; // MLO_AN_PHY or MLO_AN_FIXED
	bool started, suspended, up, pending;
};

static struct phylink *instances[DK_NET_DEVICES];

struct phylink *phylink_create(struct phylink_config *config, const struct fwnode_handle *fwnode, phy_interface_t iface,
			       const struct phylink_mac_ops *mac_ops)
{
	struct phylink *pl;
	int i;

	if (config->type != PHYLINK_NETDEV || !mac_ops->mac_config || !mac_ops->mac_link_up || !mac_ops->mac_link_down)
		return ERR_PTR(-EINVAL);
	for (i = 0; i < ARRAY_SIZE(instances) && instances[i]; i++)
		;
	pl = i < ARRAY_SIZE(instances) ? kzalloc(sizeof(*pl), GFP_KERNEL) : NULL;
	if (!pl)
		return ERR_PTR(-ENOMEM);
	pl->config = config;
	pl->ops = mac_ops;
	pl->netdev = to_net_dev(config->dev);
	pl->interface = iface;
	pl->mode = MLO_AN_PHY;
	instances[i] = pl;
	return pl;
}

void phylink_destroy(struct phylink *pl)
{
	int i;

	phylink_disconnect_phy(pl);
	for (i = 0; i < ARRAY_SIZE(instances); i++)
		if (instances[i] == pl)
			instances[i] = NULL;
	kfree(pl);
}

// leave the PHY only the speeds the MAC can do, so the two ends never agree on one it cannot
static void limit_to_mac(struct phylink *pl, struct phy_device *phy)
{
	static const struct {
		unsigned long capability;
		int bit;
	} modes[] = {
		{ MAC_10HD, ETHTOOL_LINK_MODE_10baseT_Half_BIT },
		{ MAC_10FD, ETHTOOL_LINK_MODE_10baseT_Full_BIT },
		{ MAC_100HD, ETHTOOL_LINK_MODE_100baseT_Half_BIT },
		{ MAC_100FD, ETHTOOL_LINK_MODE_100baseT_Full_BIT },
		{ MAC_1000FD, ETHTOOL_LINK_MODE_1000baseT_Full_BIT },
		{ MAC_2500FD, ETHTOOL_LINK_MODE_2500baseT_Full_BIT },
	};
	unsigned long capabilities = pl->ops->mac_get_caps ? pl->ops->mac_get_caps(pl->config, pl->interface)
							   : pl->config->mac_capabilities;
	int i;

	for (i = 0; i < ARRAY_SIZE(modes); i++)
		if (!(capabilities & modes[i].capability))
			linkmode_clear_bit(modes[i].bit, phy->advertising);
}

int phylink_connect_phy(struct phylink *pl, struct phy_device *phy)
{
	int error;

	if (!phy)
		return -ENODEV;
	if (pl->phy)
		return -EBUSY;
	error = phy_connect_direct(pl->netdev, phy, NULL, pl->interface);
	if (error)
		return error;
	phy->phylink = pl;
	limit_to_mac(pl, phy);
	pl->phy = phy;
	return 0;
}

void phylink_disconnect_phy(struct phylink *pl)
{
	if (!pl->phy)
		return;
	pl->phy->phylink = NULL;
	phy_disconnect(pl->phy);
	pl->phy = NULL;
}

static void link_down(struct phylink *pl)
{
	if (!pl->up)
		return;
	pl->up = false;
	netif_carrier_off(pl->netdev);
	pl->ops->mac_link_down(pl->config, pl->mode, pl->interface);
}

static void link_up(struct phylink *pl, struct phy_device *phy, int speed, int duplex)
{
	link_down(pl); // a new speed: down first
	pl->up = true;
	pl->ops->mac_link_up(pl->config, phy, pl->mode, pl->interface, speed, duplex, false, false);
	netif_carrier_on(pl->netdev);
}

void lx_phylink_change(struct phylink *pl, struct phy_device *phy)
{
	if (!pl->started || pl->mode != MLO_AN_PHY)
		return;
	if (phy->link)
		link_up(pl, phy, phy->speed, phy->duplex);
	else
		link_down(pl);
}

void lx_phylink_run(void)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(instances); i++) {
		struct phylink *pl = instances[i];

		if (pl && pl->pending) {
			pl->pending = false;
			link_up(pl, NULL, pl->fixed.speed, pl->fixed.duplex);
		}
	}
}

int phylink_set_fixed_link(struct phylink *pl, const struct phylink_link_state *state)
{
	if (pl->started)
		return -EBUSY;
	pl->fixed = *state;
	pl->mode = MLO_AN_FIXED;
	return 0;
}

void phylink_start(struct phylink *pl)
{
	struct phylink_link_state state = {
		.interface = pl->interface,
		.speed = pl->mode == MLO_AN_FIXED ? pl->fixed.speed : SPEED_UNKNOWN,
		.duplex = pl->mode == MLO_AN_FIXED ? pl->fixed.duplex : DUPLEX_UNKNOWN,
	};

	if (pl->ops->mac_select_pcs && !IS_ERR_OR_NULL(pl->ops->mac_select_pcs(pl->config, pl->interface)))
		pr_warn_once("derp: a link over a PCS (SerDes) is not supported\n");
	netif_carrier_off(pl->netdev);
	if (pl->ops->mac_prepare)
		pl->ops->mac_prepare(pl->config, pl->mode, pl->interface);
	pl->ops->mac_config(pl->config, pl->mode, &state);
	if (pl->ops->mac_finish)
		pl->ops->mac_finish(pl->config, pl->mode, pl->interface);
	pl->started = true;
	if (pl->mode == MLO_AN_FIXED) {
		pl->pending = true; // from lx_run, after the driver has finished opening
	} else if (pl->phy) {
		pl->phy->link = 0;
		phy_start(pl->phy);
	}
}

void phylink_stop(struct phylink *pl)
{
	if (!pl->started)
		return;
	pl->started = false;
	pl->pending = false;
	if (pl->mode == MLO_AN_PHY && pl->phy)
		phy_stop(pl->phy);
	link_down(pl);
}

void phylink_suspend(struct phylink *pl, bool mac_wol)
{
	pl->suspended = pl->started;
	phylink_stop(pl);
}

void phylink_resume(struct phylink *pl)
{
	if (pl->suspended)
		phylink_start(pl);
	pl->suspended = false;
}

void phylink_mac_change(struct phylink *pl, bool up)
{
	if (pl->phy)
		phy_mac_interrupt(pl->phy);
}

// no device tree, no wake on LAN, no energy efficient ethernet
int phylink_of_phy_connect(struct phylink *pl, struct device_node *dn, u32 flags)
{
	return -ENODEV;
}

int phylink_mii_ioctl(struct phylink *pl, struct ifreq *ifr, int cmd)
{
	return -EOPNOTSUPP;
}

int phylink_ethtool_set_wol(struct phylink *pl, struct ethtool_wolinfo *wol)
{
	return -EOPNOTSUPP;
}

void phylink_ethtool_get_wol(struct phylink *pl, struct ethtool_wolinfo *wol)
{
}

int phylink_ethtool_get_eee(struct phylink *link, struct ethtool_keee *eee)
{
	return -EOPNOTSUPP;
}

int phylink_ethtool_set_eee(struct phylink *link, struct ethtool_keee *eee)
{
	return -EOPNOTSUPP;
}
