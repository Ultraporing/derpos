// Batch 17: what the Wangxun and Intel common libraries (compiled in) still need.
#include <linux/pci.h>
#include <linux/errno.h>
#include <linux/workqueue.h>
#include <linux/phy.h>
#include <net/page_pool/types.h>
#include <net/xdp.h>

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

struct workqueue_struct *derp_system_power_efficient_wq __asm__("system_power_efficient_wq");
struct workqueue_struct *derp_system_power_efficient_wq;

LX(int, pci_alloc_irq_vectors_affinity, (struct pci_dev *dev, unsigned int min, unsigned int max, unsigned int flags,
					  struct irq_affinity *affinity))
{
	return pci_alloc_irq_vectors(dev, min, max, flags);
}

LX(const char *, phy_speed_to_str, (int speed)) { return speed > 0 ? "up" : "unknown"; }
LX(int, phylink_ethtool_ksettings_set, (void *pl, const void *kset)) { return -EOPNOTSUPP; }
LX(int, phylink_ethtool_nway_reset, (void *pl)) { return -EOPNOTSUPP; }
LX(int, xdp_reg_page_pool, (struct page_pool *pool)) { return 0; }
LX(void, xdp_unreg_page_pool, (const struct page_pool *pool)) { }
