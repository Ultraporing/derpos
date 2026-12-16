// What the drivers of USB adapters with their own PHY need besides phylink: a PHY connected by its bus name
// (ax88172a) and an IRQ domain (smsc95xx, lan78xx). Uses the made-up PHY of phylink_test.h.
#include <linux/irq.h>
#include <linux/irqdomain.h>

static int flows, mapped;

static void flow(struct irq_desc *desc)
{
	flows += irq_desc_get_chip_data(desc) == &flows;
}

static int map_one(struct irq_domain *domain, unsigned int virq, irq_hw_number_t hwirq)
{
	mapped++;
	irq_set_chip_data(virq, domain->host_data);
	irq_set_chip_and_handler(virq, &dummy_irq_chip, flow);
	return 0;
}

static void unmap_one(struct irq_domain *domain, unsigned int virq)
{
	mapped--;
}

static const struct irq_domain_ops probe_ops = { .map = map_one, .unmap = unmap_one };

// 0, or the number of the step that went wrong
static int irqdomain_steps(void)
{
	struct irq_domain *domain = irq_domain_create_linear(NULL, 4, &probe_ops, &flows);
	unsigned int virq;
	int failed = 0;

	if (IS_ERR_OR_NULL(domain))
		return 1;
	flows = mapped = 0;
	virq = irq_create_mapping(domain, 2);
	if (!virq || mapped != 1 || irq_find_mapping(domain, 2) != virq || irq_create_mapping(domain, 2) != virq)
		failed = 2;
	else if (generic_handle_domain_irq(domain, 2) || generic_handle_irq_safe(virq) || flows != 2)
		failed = 3;
	else if (!generic_handle_domain_irq(domain, 3))
		failed = 4;
	if (virq)
		irq_dispose_mapping(virq);
	if (!failed && (mapped || irq_find_mapping(domain, 2)))
		failed = 5;
	irq_domain_remove(domain);
	return failed;
}

static void heard(struct net_device *dev) { }

static int name_steps(struct net_device *dev)
{
	struct mii_bus *bus = mdiobus_alloc();
	struct phy_device *phy;
	int failed = 10;

	memset(fake, 0, sizeof(fake));
	fake[MII_PHYSID1] = 0x0141;
	fake[MII_PHYSID2] = 0x0cc2;
	if (!bus)
		return failed;
	bus->name = "probe";
	snprintf(bus->id, sizeof(bus->id), "probe-001:002");
	bus->read = fake_read;
	bus->write = fake_write;
	if (!mdiobus_register(bus)) {
		phy = phy_connect(dev, "probe-001:002:05", heard, PHY_INTERFACE_MODE_MII);
		if (IS_ERR(phy))
			failed = 11;
		else {
			failed = phy->mdio.addr != 5 || dev->phydev != phy ? 12 : 0;
			phy_disconnect(phy);
		}
		if (!failed && !IS_ERR(phy_connect(dev, "probe-001:05", heard, PHY_INTERFACE_MODE_MII)))
			failed = 13;
		mdiobus_unregister(bus);
		if (!failed && !IS_ERR(phy_connect(dev, "probe-001:002:05", heard, PHY_INTERFACE_MODE_MII)))
			failed = 14;
	}
	mdiobus_free(bus);
	return failed;
}

static void test_own_lan(void)
{
	struct net_device *dev = alloc_etherdev(0);
	int irq = irqdomain_steps(), name = dev ? name_steps(dev) : -1;

	if (irq || name)
		pr_info("probe: irqdomain WRONG at step %d, phy by name at step %d\n", irq, name);
	else
		pr_info("probe: irqdomain and phy by name ok\n");
	if (dev)
		free_netdev(dev);
}
