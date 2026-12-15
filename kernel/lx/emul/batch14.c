// Batch 14: the id map (idr) on the xarray, big-endian register access, small helpers, interrupt domain and MTD
// "not there" answers, and the CDC NCM driver of Linux as part of the layer (other USB drivers call its functions).
#include <linux/module.h>
#include <linux/idr.h>
#include <linux/xarray.h>
#include <linux/io.h>
#include <linux/pci.h>
#include <linux/skbuff.h>
#include <linux/netdevice.h>
#include <linux/usb.h>
#include <linux/usb/usbnet.h>
#include <linux/usb/cdc.h>
#include <linux/clk-provider.h>
#include <linux/mutex.h>
#include "derp.h"

const struct usb_device_id *lx_usb_match(struct usb_interface *intf, const struct usb_device_id *id);

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- idr: a map from small numbers to pointers
LX(int, idr_alloc, (struct idr *idr, void *ptr, int start, int end, gfp_t gfp))
{
	int limit = end > 0 ? end : INT_MAX;

	for (int id = start; id < limit; id++)
		if (!xa_load(&idr->idr_rt, id)) {
			if (xa_err(xa_store(&idr->idr_rt, id, ptr, gfp)))
				return -ENOMEM;
			return id;
		}
	return -ENOSPC;
}
LX(void *, idr_find, (const struct idr *idr, unsigned long id)) { return xa_load((struct xarray *)&idr->idr_rt, id); }
LX(void *, idr_remove, (struct idr *idr, unsigned long id)) { return xa_erase(&idr->idr_rt, id); }
LX(void, idr_destroy, (struct idr *idr)) { xa_destroy(&idr->idr_rt); }

LX(u32, ioread32be, (const void __iomem *addr)) { return swab32(ioread32((void __iomem *)addr)); }
LX(void, iowrite32be, (u32 value, void __iomem *addr)) { iowrite32(swab32(value), addr); }

LX(void *, kmemdup_nul, (const char *s, size_t len, gfp_t gfp))
{
	char *copy = kmalloc(len + 1, gfp);

	if (copy) {
		memcpy(copy, s, len);
		copy[len] = 0;
	}
	return copy;
}
LX(void, kfree_sensitive, (const void *p))
{
	if (p) {
		memset((void *)p, 0, ksize(p));
		kfree(p);
	}
}
LX(int, kstrtouint, (const char *s, unsigned int base, unsigned int *res))
{
	unsigned long long value;
	int error = kstrtoull(s, base, &value);

	if (!error)
		*res = value;
	return error;
}
LX(unsigned long, nsecs_to_jiffies, (u64 n)) { return n / (1000000000ull / HZ); }
LX(u64, ktime_get_mono_fast_ns, (void)) { return dk_time_ms() * 1000000ull; }
LX(int, mutex_lock_interruptible_nested, (struct mutex *lock, unsigned int subclass)) { mutex_lock(lock); return 0; }
LX(bool, ipv6_ext_hdr, (u8 nexthdr)) { return nexthdr == 0 || nexthdr == 43 || nexthdr == 44 || nexthdr == 60; }
LX(int, ipv6_find_hdr, (const struct sk_buff *skb, unsigned int *offset, int target, unsigned short *fragoff, int *fragflg)) { return -ENOENT; }
const struct kernel_param_ops param_ops_ushort = { };

LX(void, pci_cfg_access_lock, (struct pci_dev *dev)) { }
LX(void, pci_cfg_access_unlock, (struct pci_dev *dev)) { }
LX(int, pci_iov_vf_id, (struct pci_dev *dev)) { return -EINVAL; }
LX(int, pci_msix_alloc_irq_at, (struct pci_dev *dev, unsigned int index, const void *affdesc)) { return -ENOSPC; }
LX(void, pci_msix_free_irq, (struct pci_dev *dev, void *map)) { }
LX(void, page_pool_enable_direct_recycling, (void *pool, void *napi)) { }
LX(void, page_pool_disable_direct_recycling, (void *pool)) { }
LX(bool, netdev_port_same_parent_id, (void *a, void *b)) { return false; }
LX(void *, netdev_master_upper_dev_get, (void *dev)) { return NULL; }
LX(void *, netdev_lower_get_next, (void *dev, void **iter)) { return NULL; }
LX(int, netdev_walk_all_lower_dev, (void *dev, void *fn, void *priv)) { return 0; }
LX(void, irq_modify_status, (unsigned int irq, unsigned long clr, unsigned long set)) { }
LX(void, irq_domain_remove, (void *domain)) { }
LX(void, irq_dispose_mapping, (unsigned int virq)) { }
LX(unsigned int, irq_create_mapping_affinity, (void *domain, unsigned long hwirq, const void *affinity)) { return 0; }
LX(int, mtd_device_parse_register, (void *mtd, const char *const *types, void *parser_data, const void *parts, int nr_parts)) { return -ENODEV; }
LX(int, mtd_device_unregister, (void *mtd)) { return 0; }
LX(void *, clk_register_fixed_rate, (void *dev, const char *name, const char *parent, unsigned long flags, unsigned long rate)) { return ERR_PTR(-ENODEV); }
LX(void, clk_unregister_fixed_rate, (void *clk)) { }
LX(void *, __devm_request_region, (void *dev, void *parent, unsigned long long start, unsigned long long n, const char *name)) { return (void *)1; }
LX(const struct usb_device_id *, usb_match_id, (struct usb_interface *interface, const struct usb_device_id *id))
{
	return id ? lx_usb_match(interface, id) : NULL;
}

// ---- cdc_ncm: part of the layer, registered with the other built-in USB drivers
#undef module_usb_driver
#define module_usb_driver(x)
#include "drivers/net/usb/cdc_ncm.c"

void lx_usb_builtin_ncm(void)
{
	static bool done;

	if (!done) {
		done = true;
		usb_register(&cdc_ncm_driver);
	}
}
