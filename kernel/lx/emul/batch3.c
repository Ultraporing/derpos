// Batch 3: power management, clocks, LEDs, PTP, DCA, VPD, DMI and the other parts of Linux that a PC network driver
// asks for and DerpOS has no use for. Each answers the way Linux does when the feature is not there (nothing to
// do, "not supported", or an error pointer), so a driver takes its path for hardware without it.
//
// The functions are written with their own names and the Linux name as the symbol, so that no header of whatever
// configuration a module was built with can disagree with them. Arguments and results are what the callers expect.
#include <linux/types.h>
#include <linux/errno.h>
#include <linux/err.h>
#include <linux/string.h>
#include <linux/skbuff.h>
#include <linux/jiffies.h>
#include <linux/delay.h>
#include <linux/workqueue.h>
#include <linux/timer.h>
#include "derp.h"

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- power management: the PC is always on
LX(int, __pm_runtime_idle, (void *dev, int rpmflags)) { return 0; }
LX(int, __pm_runtime_resume, (void *dev, int rpmflags)) { return 1; }
LX(int, pm_schedule_suspend, (void *dev, unsigned int delay)) { return 0; }
LX(int, device_wakeup_enable, (void *dev)) { return 0; }
LX(int, device_wakeup_disable, (void *dev)) { return 0; }
LX(void, device_set_wakeup_capable, (void *dev, bool capable)) { }
LX(int, pci_pme_active, (void *dev, bool enable)) { return 0; }
LX(bool, pci_pme_capable, (void *dev, int state)) { return false; }
LX(int, pci_choose_state, (void *dev, int state)) { return 0; }
LX(void, cpu_latency_qos_add_request, (void *request, int value)) { }
LX(void, cpu_latency_qos_update_request, (void *request, int value)) { }
LX(void, cpu_latency_qos_remove_request, (void *request)) { }
unsigned int pm_suspend_global_flags;

// ---- clocks, LEDs, hardware monitoring, I2C: none
LX(int, clk_enable, (void *clk)) { return 0; }
LX(void, clk_disable, (void *clk)) { }
LX(int, clk_prepare, (void *clk)) { return 0; }
LX(void, clk_unprepare, (void *clk)) { }
LX(void *, devm_clk_get_optional_enabled, (void *dev, const char *id)) { return NULL; }
LX(int, led_classdev_register_ext, (void *parent, void *led, void *init)) { return 0; }
LX(void, led_classdev_unregister, (void *led)) { }
LX(void *, devm_hwmon_device_register_with_groups, (void *dev, const char *name, void *data, const void *groups)) { return ERR_PTR(-ENODEV); }
LX(void *, devm_hwmon_device_register_with_info, (void *dev, const char *name, void *data, const void *chip, const void *groups)) { return ERR_PTR(-ENODEV); }
LX(void *, hwmon_device_register_with_groups, (void *dev, const char *name, void *data, const void *groups)) { return ERR_PTR(-ENODEV); }
LX(void, hwmon_device_unregister, (void *dev)) { }
LX(void *, i2c_new_client_device, (void *adapter, const void *info)) { return ERR_PTR(-ENODEV); }
LX(int, driver_for_each_device, (void *drv, void *start, void *data, int (*fn)(void *, void *))) { return 0; }

// ---- PTP clocks, PCIe time measurement, DCA, AF_XDP zero copy: not offered (a driver goes on without)
LX(void *, ptp_clock_register, (void *info, void *parent)) { return ERR_PTR(-EOPNOTSUPP); }
LX(int, ptp_clock_unregister, (void *clock)) { return 0; }
LX(int, ptp_clock_index, (void *clock)) { return -1; }
LX(void, ptp_clock_event, (void *clock, void *event)) { }
LX(int, ptp_find_pin, (void *clock, int func, unsigned int chan)) { return -1; }
LX(int, pci_enable_ptm, (void *dev, unsigned int *granularity)) { return -EINVAL; }
LX(void, pci_disable_ptm, (void *dev)) { }
LX(bool, pcie_ptm_enabled, (void *dev)) { return false; }
LX(void, ktime_get_snapshot, (void *snapshot)) { }
LX(int, dca_add_requester, (void *dev)) { return -ENODEV; }
LX(int, dca_remove_requester, (void *dev)) { return -ENODEV; }
LX(int, dca3_get_tag, (void *dev, int cpu)) { return -ENODEV; }
LX(int, dca_register_notify, (void *nb)) { return 0; }
LX(int, dca_unregister_notify, (void *nb)) { return 0; }
LX(void, static_key_slow_inc, (void *key)) { }
LX(void, static_key_slow_dec, (void *key)) { }

// ---- PCI
LX(int, pci_try_set_mwi, (void *dev)) { return 0; }
LX(int, pcim_request_all_regions, (void *dev, const char *name)) { return 0; }
LX(void *, pci_map_rom, (void *dev, size_t *size)) { return NULL; }
LX(void, pci_unmap_rom, (void *dev, void *rom)) { }
LX(int, pcie_get_readrq, (void *dev)) { return 512; }
LX(void *, pci_get_slot, (void *bus, unsigned int devfn)) { return NULL; }
LX(void *, pci_get_domain_bus_and_slot, (int domain, unsigned int bus, unsigned int devfn)) { return NULL; }
LX(int, pci_dev_present, (const void *ids)) { return 0; }
LX(void, pci_intx, (void *dev, int enable)) { }
LX(int, pci_sriov_set_totalvfs, (void *dev, u16 numvfs)) { return -ENOSYS; }
LX(int, pci_wait_for_pending_transaction, (void *dev)) { return 1; }
LX(bool, pci_msi_enabled, (void)) { return true; }
LX(void *, pci_vpd_alloc, (void *dev, unsigned int *size)) { return ERR_PTR(-ENODEV); }
LX(int, pci_vpd_find_ro_info_keyword, (const void *buf, unsigned int len, const char *kw, unsigned int *size)) { return -ENOENT; }
LX(int, pci_vpd_check_csum, (const void *buf, unsigned int len)) { return -ENOENT; }
LX(ssize_t, pci_read_vpd_any, (void *dev, loff_t pos, size_t count, void *buf)) { return -ENODEV; }
LX(ssize_t, pci_write_vpd_any, (void *dev, loff_t pos, size_t count, const void *buf)) { return -ENODEV; }
LX(int, dev_warn_probe, (void *dev, int err, const char *fmt, ...)) { return err; }
LX(int, device_get_mac_address, (void *dev, char *addr)) { return -ENOENT; }
LX(int, platform_get_ethdev_address, (void *dev, void *netdev)) { return -ENODEV; }
LX(int, of_get_ethdev_address, (void *np, void *netdev)) { return -ENODEV; }
LX(int, dmi_check_system, (const void *list)) { return 0; }
LX(const void *, dmi_first_match, (const void *list)) { return NULL; }
LX(bool, cc_platform_has, (int attr)) { return false; }
LX(bool, capable, (int cap)) { return true; }

// ---- the platform bus and device tree: a PC has neither
LX(int, __platform_driver_register, (void *driver, void *owner)) { return -ENODEV; }
LX(void, platform_driver_unregister, (void *driver)) { }
LX(void *, devm_platform_ioremap_resource, (void *pdev, unsigned int index)) { return ERR_PTR(-ENODEV); }
LX(unsigned int, irq_of_parse_and_map, (void *node, int index)) { return 0; }
LX(const void *, of_device_get_match_data, (const void *dev)) { return NULL; }
char pci_bus_type[512];
char derp_ioport_resource[128] __asm__("ioport_resource");
LX(void *, __request_region, (void *parent, unsigned long long start, unsigned long long n, const char *name, int flags)) { return (void *)1; }
LX(void, __release_region, (void *parent, unsigned long long start, unsigned long long n)) { }
LX(unsigned long, probe_irq_on, (void)) { return 0; }
LX(int, probe_irq_off, (unsigned long mask)) { return 0; }
LX(int, debugfs_change_name, (void *dentry, const char *fmt, ...)) { return 0; }

// ---- time, waiting, scheduling
LX(long long, ktime_get_real_seconds, (void)) { return dk_time_ms() / 1000; }
LX(void, ktime_get_real_ts64, (long long *ts)) { ts[0] = dk_time_ms() / 1000; ts[1] = dk_time_ms() % 1000 * 1000000; }
LX(unsigned long, jiffies_to_usecs, (const unsigned long j)) { return j * (1000000 / HZ); }
LX(unsigned int, jiffies_to_msecs, (const unsigned long j)) { return j * 1000 / HZ; }
LX(void, schedule, (void)) { msleep(1); }
LX(long, schedule_timeout_interruptible, (long timeout)) { msleep(jiffies_to_msecs(timeout)); return 0; }
LX(void, disable_irq_nosync, (unsigned int irq)) { extern void lx_irq_enable(unsigned int, int); lx_irq_enable(irq, 0); }
LX(bool, disable_hardirq, (unsigned int irq)) { return false; }
LX(void, __tasklet_hi_schedule, (void *t)) { extern void __tasklet_schedule(void *); __tasklet_schedule(t); }
LX(bool, cancel_delayed_work, (void *work)) { return cancel_delayed_work_sync((struct delayed_work *)work); }
LX(int, timer_delete, (void *timer)) { return timer_delete_sync((struct timer_list *)timer); }
LX(void, down, (void *sem)) { }
LX(int, down_interruptible, (void *sem)) { return 0; }
LX(int, down_timeout, (void *sem, long timeout)) { return 0; }
LX(int, down_trylock, (void *sem)) { return 0; }
LX(void, up, (void *sem)) { }

// ---- memory, strings, bitmaps, packets
LX(void, memcpy_toio, (volatile void *to, const void *from, size_t count))
{
	volatile unsigned char *out = to;
	const unsigned char *in = from;

	while (count--)
		*out++ = *in++;
}

LX(void *, devm_ioremap, (void *dev, unsigned long long start, unsigned long size)) { return (void *)start; }
LX(size_t, strlcat, (char *dest, const char *src, size_t count))
{
	size_t dlen = strlen(dest), slen = strlen(src);

	if (dlen < count) {
		size_t n = slen >= count - dlen ? count - dlen - 1 : slen;

		memcpy(dest + dlen, src, n);
		dest[dlen + n] = 0;
	}
	return dlen + slen;
}

LX(int, __bitmap_equal, (const unsigned long *a, const unsigned long *b, unsigned int bits))
{
	unsigned int i;

	for (i = 0; i < bits; i++)
		if ((a[i / 64] ^ b[i / 64]) >> (i % 64) & 1)
			return 0;
	return 1;
}

LX(int, __bitmap_subset, (const unsigned long *a, const unsigned long *b, unsigned int bits))
{
	unsigned int i;

	for (i = 0; i < bits; i++)
		if ((a[i / 64] & ~b[i / 64]) >> (i % 64) & 1)
			return 0;
	return 1;
}

LX(int, __bitmap_and, (unsigned long *dst, const unsigned long *a, const unsigned long *b, unsigned int bits))
{
	unsigned int i, any = 0;

	for (i = 0; i < (bits + 63) / 64; i++)
		any |= (dst[i] = a[i] & b[i]);
	return any != 0;
}

LX(unsigned int, __bitmap_weight, (const unsigned long *a, unsigned int bits))
{
	unsigned int i, n = 0;

	for (i = 0; i < bits; i++)
		n += a[i / 64] >> (i % 64) & 1;
	return n;
}

LX(struct sk_buff *, build_skb, (void *data, unsigned int frag_size)) { return napi_build_skb(data, frag_size); }
LX(void, skb_copy_and_csum_dev, (const struct sk_buff *skb, u8 *to)) { skb_copy_bits(skb, 0, to, skb->len); }
LX(struct sk_buff *, skb_copy_expand, (const struct sk_buff *skb, int newheadroom, int newtailroom, gfp_t flags))
{
	struct sk_buff *copy = __alloc_skb(newheadroom + skb->len + newtailroom, flags, 0, NUMA_NO_NODE);

	if (!copy)
		return NULL;
	skb_reserve(copy, newheadroom);
	skb_copy_bits(skb, 0, skb_put(copy, skb->len), skb->len);
	copy->dev = skb->dev;
	copy->protocol = skb->protocol;
	return copy;
}
