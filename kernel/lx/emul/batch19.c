// Batch 19: small functions that many drivers lack, or that are the last ones a driver lacks.
#include <linux/pci.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/skbuff.h>
#include <linux/bitmap.h>
#include <linux/bitops.h>
#include <linux/cpumask.h>
#include <linux/mutex.h>
#include <linux/phy.h>
#include <linux/time.h>
#include <linux/err.h>

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- bitmaps and CPU masks
#define ONE(i) [(i) + 1][0] = 1UL << (i)
#define FOUR(i) ONE(i), ONE((i) + 1), ONE((i) + 2), ONE((i) + 3)
#define SIXTEEN(i) FOUR(i), FOUR((i) + 4), FOUR((i) + 8), FOUR((i) + 12)
// cpumask_of(cpu) is a row of this table: one bit set, per bit of a word
const unsigned long cpu_bit_bitmap[BITS_PER_LONG + 1][BITS_TO_LONGS(NR_CPUS)] = {
	SIXTEEN(0), SIXTEEN(16), SIXTEEN(32), SIXTEEN(48),
};
const DECLARE_BITMAP(cpu_all_bits, NR_CPUS) = { [0 ... BITS_TO_LONGS(NR_CPUS) - 1] = ~0UL };

unsigned long _find_last_bit(const unsigned long *address, unsigned long size)
{
	unsigned long i = size;

	while (i--)
		if (test_bit(i, address))
			return i;
	return size;
}

void __bitmap_or(unsigned long *to, const unsigned long *a, const unsigned long *b, unsigned int bits)
{
	for (unsigned int i = 0; i < BITS_TO_LONGS(bits); i++)
		to[i] = a[i] | b[i];
}

unsigned long bitmap_find_next_zero_area_off(unsigned long *map, unsigned long size, unsigned long start,
					     unsigned int nr, unsigned long align_mask, unsigned long align_offset)
{
	unsigned long index, end, i;

again:
	index = find_next_zero_bit(map, size, start);
	index = __ALIGN_MASK(index + align_offset, align_mask) - align_offset;
	end = index + nr;
	if (end > size)
		return end;
	i = find_next_bit(map, end, index);
	if (i < end) {
		start = i + 1;
		goto again;
	}
	return index;
}

// ---- locks, time
LX(int, mutex_lock_interruptible, (struct mutex *lock)) { mutex_lock(lock); return 0; }

void time64_to_tm(time64_t totalsecs, int offset, struct tm *result)
{
	static const int before[] = { 0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334, 365 };
	long long seconds = totalsecs + offset, days = seconds / 86400, rest = seconds % 86400;
	long year = 1970;
	int month = 0, leap;

	if (rest < 0) {
		rest += 86400;
		days--;
	}
	result->tm_hour = rest / 3600;
	result->tm_min = rest % 3600 / 60;
	result->tm_sec = rest % 60;
	result->tm_wday = ((days + 4) % 7 + 7) % 7;
	for (;;) {
		int length;

		leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
		length = 365 + leap;
		if (days >= 0 && days < length)
			break;
		if (days < 0) {
			year--;
			days += 365 + (year % 4 == 0 && (year % 100 != 0 || year % 400 == 0));
		} else {
			year++;
			days -= length;
		}
	}
	while (days >= before[month + 1] + (month >= 1 ? leap : 0))
		month++;
	result->tm_yday = days;
	result->tm_year = year - 1900;
	result->tm_mon = month;
	result->tm_mday = days - before[month] - (month >= 2 ? leap : 0) + 1;
}

// ---- network core
void netif_receive_skb_list(struct list_head *head)
{
	struct sk_buff *skb, *next;

	list_for_each_entry_safe(skb, next, head, list) {
		skb_list_del_init(skb);
		netif_receive_skb(skb);
	}
}

void skb_queue_head(struct sk_buff_head *list, struct sk_buff *newsk) { __skb_queue_head(list, newsk); }
void skb_unlink(struct sk_buff *skb, struct sk_buff_head *list) { __skb_unlink(skb, list); }
LX(bool, skb_defer_rx_timestamp, (struct sk_buff *skb)) { return false; }
LX(void, netdev_core_stats_inc, (struct net_device *dev, u32 offset)) { }
LX(void, netif_threaded_enable, (struct net_device *dev)) { }
// device memory (netmem) is never handed to a driver
LX(void, get_netmem, (unsigned long netmem)) { }
LX(void, put_netmem, (unsigned long netmem)) { }
// netconsole, which is not there
LX(void, ei_poll, (struct net_device *dev)) { }
LX(int, macsec_pn_wrapped, (void *secy, void *tx_sa)) { return 0; }

LX(int, dev_set_mtu, (struct net_device *dev, int new_mtu))
{
	if (new_mtu < dev->min_mtu || (dev->max_mtu && new_mtu > dev->max_mtu))
		return -EINVAL;
	if (dev->netdev_ops->ndo_change_mtu)
		return dev->netdev_ops->ndo_change_mtu(dev, new_mtu);
	dev->mtu = new_mtu;
	return 0;
}

LX(int, dev_uc_add_excl, (struct net_device *dev, const unsigned char *addr)) { return -EOPNOTSUPP; }
LX(int, dev_mc_add_excl, (struct net_device *dev, const unsigned char *addr)) { return -EOPNOTSUPP; }
LX(void *, __dev_get_by_index, (void *net, int ifindex)) { return NULL; }
LX(void *, __neigh_create, (void *tbl, const void *pkey, void *dev, bool want_ref)) { return ERR_PTR(-EINVAL); }
LX(void, free_fib_info, (void *info)) { }

// ---- devlink (not there yet, as in batch 10)
LX(void, devl_assert_locked, (void *devlink)) { }
LX(void *, devl_health_reporter_create, (void *devlink, const void *ops, u64 graceful, void *priv))
{
	return ERR_PTR(-EOPNOTSUPP);
}
LX(void, devl_health_reporter_destroy, (void *reporter)) { }
LX(void *, devl_region_create, (void *devlink, const void *ops, u32 snapshots, u64 size))
{
	return ERR_PTR(-EOPNOTSUPP);
}
LX(void, devl_region_destroy, (void *region)) { }

// ---- debugfs, device tree, firmware nodes, ACPI, power management: none of it exists here
LX(void, debugfs_create_u32, (const char *name, umode_t mode, void *parent, u32 *value)) { }
LX(void, debugfs_create_x32, (const char *name, umode_t mode, void *parent, u32 *value)) { }
LX(void, debugfs_create_devm_seqfile, (void *dev, const char *name, void *parent, void *read)) { }
LX(void *, __dev_fwnode, (const void *dev)) { return NULL; }
LX(int, of_address_to_resource, (void *node, int index, void *resource)) { return -EINVAL; }
LX(bool, of_property_read_bool, (const void *node, const char *name)) { return false; }
LX(int, __of_mdiobus_register, (struct mii_bus *bus, void *node, struct module *owner))
{
	return __mdiobus_register(bus, owner);
}
LX(u32, acpi_evaluate_object, (void *handle, char *path, void *arguments, void *result)) { return 5; } // not found
LX(int, register_pm_notifier, (void *block)) { return 0; }
LX(int, unregister_pm_notifier, (void *block)) { return 0; }
LX(void, pm_wakeup_dev_event, (void *dev, unsigned int msec, bool hard)) { }
LX(void, pm_runtime_set_autosuspend_delay, (void *dev, int delay)) { }

// ---- memory
LX(void, devm_iounmap, (struct device *dev, void __iomem *address)) { iounmap(address); }
void *__kmalloc_large_node_noprof_derp(size_t size, gfp_t flags, int node) __asm__("__kmalloc_large_node_noprof");
void *__kmalloc_large_node_noprof_derp(size_t size, gfp_t flags, int node) { return kmalloc(size, flags); }

// ---- PHYs without hardware of their own
LX(void *, fixed_phy_register, (const void *status, void *node)) { return ERR_PTR(-ENODEV); }
LX(void, fixed_phy_unregister, (struct phy_device *phy)) { }
LX(void, phy_remove_link_mode, (struct phy_device *phy, u32 mode))
{
	linkmode_clear_bit(mode, phy->supported);
	linkmode_copy(phy->advertising, phy->supported);
}
LX(bool, phy_check_valid, (int speed, int duplex, unsigned long *features))
{
	return speed == SPEED_10 || speed == SPEED_100 || speed == SPEED_1000 || speed == SPEED_2500;
}

LX(int, dev_set_mac_address, (struct net_device *dev, void *address, void *extack))
{
	if (!dev->netdev_ops->ndo_set_mac_address)
		return -EOPNOTSUPP;
	return dev->netdev_ops->ndo_set_mac_address(dev, address);
}

// ---- no device tree and no wake on LAN
LX(void *, of_get_child_by_name, (const void *node, const char *name)) { return NULL; }
LX(int, of_property_count_elems_of_size, (const void *node, const char *name, int size)) { return -EINVAL; }
LX(int, phy_ethtool_set_wol, (struct phy_device *phy, struct ethtool_wolinfo *wol)) { return -EOPNOTSUPP; }
