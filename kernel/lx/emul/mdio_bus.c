// Access to the registers of PHYs, with the locking of Linux's drivers/net/phy (mdio_bus.c, phy-core.c): the bus lock
// is held for one register access, and for a whole paged or indirect (MMD) one, so that nothing else reaches the PHY
// while another page is selected. The `__` forms are for callers that hold it.
#include <linux/phy.h>
#include <linux/mii.h>

#define PAGE_REGISTER 31 // the Realtek PHY selects its pages with it; no other driver here uses pages

int __mdiobus_read(struct mii_bus *bus, int addr, u32 reg)
{
	return bus->read ? bus->read(bus, addr, reg) : -EOPNOTSUPP;
}

int __mdiobus_write(struct mii_bus *bus, int addr, u32 reg, u16 value)
{
	return bus->write ? bus->write(bus, addr, reg, value) : -EOPNOTSUPP;
}

int mdiobus_read(struct mii_bus *bus, int addr, u32 reg)
{
	int result;

	mutex_lock(&bus->mdio_lock);
	result = __mdiobus_read(bus, addr, reg);
	mutex_unlock(&bus->mdio_lock);
	return result;
}

int mdiobus_write(struct mii_bus *bus, int addr, u32 reg, u16 value)
{
	int result;

	mutex_lock(&bus->mdio_lock);
	result = __mdiobus_write(bus, addr, reg, value);
	mutex_unlock(&bus->mdio_lock);
	return result;
}

static int read_locked(struct phy_device *phy, u32 reg)
{
	return __mdiobus_read(phy->mdio.bus, phy->mdio.addr, reg);
}

static int write_locked(struct phy_device *phy, u32 reg, u16 value)
{
	return __mdiobus_write(phy->mdio.bus, phy->mdio.addr, reg, value);
}

int __phy_modify(struct phy_device *phy, u32 reg, u16 mask, u16 set)
{
	int old = read_locked(phy, reg);

	if (old < 0)
		return old;
	return write_locked(phy, reg, (old & ~mask) | set);
}

int phy_modify(struct phy_device *phy, u32 reg, u16 mask, u16 set)
{
	int result;

	mutex_lock(&phy->mdio.bus->mdio_lock);
	result = __phy_modify(phy, reg, mask, set);
	mutex_unlock(&phy->mdio.bus->mdio_lock);
	return result;
}

static int mmd_address(struct phy_device *phy, int devad, u32 reg)
{
	write_locked(phy, MII_MMD_CTRL, devad);
	write_locked(phy, MII_MMD_DATA, reg);
	return write_locked(phy, MII_MMD_CTRL, MII_MMD_CTRL_NOINCR | devad);
}

int __phy_write_mmd(struct phy_device *phy, int devad, u32 reg, u16 value)
{
	mmd_address(phy, devad, reg);
	return write_locked(phy, MII_MMD_DATA, value);
}

int __phy_modify_mmd(struct phy_device *phy, int devad, u32 reg, u16 mask, u16 set)
{
	mmd_address(phy, devad, reg);
	return __phy_modify(phy, MII_MMD_DATA, mask, set);
}

int phy_write_mmd(struct phy_device *phy, int devad, u32 reg, u16 value)
{
	int result;

	mutex_lock(&phy->mdio.bus->mdio_lock);
	result = __phy_write_mmd(phy, devad, reg, value);
	mutex_unlock(&phy->mdio.bus->mdio_lock);
	return result;
}

int phy_modify_mmd(struct phy_device *phy, int devad, u32 reg, u16 mask, u16 set)
{
	int result;

	mutex_lock(&phy->mdio.bus->mdio_lock);
	result = __phy_modify_mmd(phy, devad, reg, mask, set);
	mutex_unlock(&phy->mdio.bus->mdio_lock);
	return result;
}

// takes the bus lock; phy_restore_page gives it back, also after a failure
int phy_select_page(struct phy_device *phy, int page)
{
	int old, result;

	mutex_lock(&phy->mdio.bus->mdio_lock);
	old = read_locked(phy, PAGE_REGISTER);
	if (old < 0)
		return old;
	result = write_locked(phy, PAGE_REGISTER, page);
	return result < 0 ? result : old;
}

int phy_restore_page(struct phy_device *phy, int old, int ret)
{
	int result;

	if (old >= 0) {
		result = write_locked(phy, PAGE_REGISTER, old);
		if (ret >= 0 && result < 0)
			ret = result;
	} else {
		ret = old;
	}
	mutex_unlock(&phy->mdio.bus->mdio_lock);
	return ret;
}

int phy_read_paged(struct phy_device *phy, int page, u32 reg)
{
	int old = phy_select_page(phy, page);

	return phy_restore_page(phy, old, old < 0 ? old : read_locked(phy, reg));
}

int phy_write_paged(struct phy_device *phy, int page, u32 reg, u16 value)
{
	int old = phy_select_page(phy, page);

	return phy_restore_page(phy, old, old < 0 ? old : write_locked(phy, reg, value));
}

int phy_modify_paged(struct phy_device *phy, int page, u32 reg, u16 mask, u16 set)
{
	int old = phy_select_page(phy, page);

	return phy_restore_page(phy, old, old < 0 ? old : __phy_modify(phy, reg, mask, set));
}
