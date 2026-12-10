// What the e1000e driver imports beyond e1000.
#include <linux/pci.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/ethtool.h>
#include <linux/skbuff.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <linux/crc32.h>
#include <linux/netlink.h>
#include <asm/processor.h>
#include "derp.h"

struct cpuinfo_x86 boot_cpu_data;

// Messages (MSI) are not delivered yet: the driver falls back to the pin interrupt, which DerpOS asks itself.
int pci_enable_msi(struct pci_dev *dev)
{
	return -ENOSYS;
}

int pci_enable_msix_range(struct pci_dev *dev, struct msix_entry *entries, int min, int max)
{
	return -ENOSYS;
}

void pci_disable_msi(struct pci_dev *dev)
{
}

void pci_disable_msix(struct pci_dev *dev)
{
}

// no link power saving, no wake up
int pci_disable_link_state(struct pci_dev *dev, int state)
{
	return 0;
}

int pci_disable_link_state_locked(struct pci_dev *dev, int state)
{
	return 0;
}

bool pci_dev_run_wake(struct pci_dev *dev)
{
	return false;
}

int pci_prepare_to_sleep(struct pci_dev *dev)
{
	return 0;
}

void pci_restore_state(struct pci_dev *dev)
{
}

int pci_request_selected_regions_exclusive(struct pci_dev *dev, int bars, const char *name)
{
	return 0;
}

void *vmalloc_noprof(unsigned long size)
{
	return dk_alloc(size, PAGE_SIZE);
}

char *kstrdup(const char *text, gfp_t flags)
{
	size_t length;
	char *copy;

	if (!text)
		return NULL;
	length = strlen(text) + 1;
	copy = dk_alloc(length, 16);
	if (copy)
		memcpy(copy, text, length);
	return copy;
}

u32 crc32_le(u32 crc, const void *data, size_t length)
{
	const u8 *byte = data;
	int bit;

	while (length--) {
		crc ^= *byte++;
		for (bit = 0; bit < 8; bit++)
			crc = (crc >> 1) ^ (0xedb88320 & -(crc & 1));
	}
	return crc;
}

bool __bitmap_andnot(unsigned long *to, const unsigned long *a, const unsigned long *b, unsigned int bits)
{
	unsigned long any = 0;
	unsigned int i;

	for (i = 0; i < BITS_TO_LONGS(bits); i++)
		any |= to[i] = a[i] & ~b[i];
	return any != 0;
}

struct sk_buff *__netdev_alloc_skb(struct net_device *dev, unsigned int length, gfp_t flags)
{
	struct sk_buff *skb = __alloc_skb(length + NET_SKB_PAD, flags, 0, NUMA_NO_NODE);

	if (skb) {
		skb_reserve(skb, NET_SKB_PAD);
		skb->dev = dev;
	}
	return skb;
}

void dev_kfree_skb_irq_reason(struct sk_buff *skb, enum skb_drop_reason reason)
{
	dev_kfree_skb_any_reason(skb, reason);
}

struct rtnl_link_stats64 *dev_get_stats(struct net_device *dev, struct rtnl_link_stats64 *stats)
{
	memset(stats, 0, sizeof(*stats));
	return stats;
}

u32 ethtool_op_get_link(struct net_device *dev)
{
	return netif_carrier_ok(dev);
}

netdev_features_t passthru_features_check(struct sk_buff *skb, struct net_device *dev, netdev_features_t features)
{
	return features;
}

void netdev_rss_key_fill(void *buffer, size_t length)
{
	memset(buffer, 0x6d, length);
}

void do_trace_netlink_extack(const char *message)
{
}

unsigned long dev_trans_start(struct net_device *dev)
{
	return jiffies;
}
