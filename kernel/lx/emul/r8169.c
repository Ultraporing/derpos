// What the Realtek r8169 driver imports beyond the Intel ones (the PHY library is in phy.c).
#include <linux/pci.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/workqueue.h>
#include <linux/random.h>
#include <linux/dma-mapping.h>
#include <linux/io.h>
#include <linux/bitrev.h>
#include "derp.h"

#define R2(n) (n), (n) + 2 * 64, (n) + 1 * 64, (n) + 3 * 64
#define R4(n) R2(n), R2((n) + 2 * 16), R2((n) + 1 * 16), R2((n) + 3 * 16)
#define R6(n) R4(n), R4((n) + 2 * 4), R4((n) + 1 * 4), R4((n) + 3 * 4)
const u8 byte_rev_table[256] = { R6(0), R6(2), R6(1), R6(3) };

int dev_err_probe(const struct device *dev, int error, const char *format, ...)
{
	printk(KERN_ERR "derp: probe failed (%d): %s\n", error, format);
	return error;
}

struct net_device *devm_alloc_etherdev_mqs(struct device *dev, int size, unsigned int tx, unsigned int rx)
{
	return alloc_etherdev_mqs(size, tx, rx);
}

void *dmam_alloc_attrs(struct device *dev, size_t size, dma_addr_t *handle, gfp_t flags, unsigned long attrs)
{
	return dma_alloc_attrs(dev, size, handle, flags, attrs);
}

int eth_mac_addr(struct net_device *dev, void *p)
{
	struct sockaddr *address = p;

	if (!is_valid_ether_addr(address->sa_data))
		return -EADDRNOTAVAIL;
	dev_addr_mod(dev, 0, address->sa_data, ETH_ALEN);
	return 0;
}

void get_random_bytes(void *buffer, size_t length)
{
	static u32 state;
	u8 *out = buffer;

	if (!state)
		state = dk_time_ms() | 1;
	while (length--) {
		state ^= state << 13;
		state ^= state >> 17;
		state ^= state << 5;
		*out++ = state;
	}
}

void memcpy_fromio(void *to, const volatile void __iomem *from, size_t count)
{
	u8 *out = to;
	const volatile u8 *in = (const volatile u8 *)from;

	while (count--)
		*out++ = *in++;
}

// no counters are kept
void netdev_stats_to_stats64(struct rtnl_link_stats64 *stats64, const struct net_device_stats *netdev_stats)
{
	memset(stats64, 0, sizeof(*stats64));
}

void dev_fetch_sw_netstats(struct rtnl_link_stats64 *s, const struct pcpu_sw_netstats __percpu *netstats)
{
}

void netdev_sw_irq_coalesce_default_on(struct net_device *dev)
{
}

void netdev_update_features(struct net_device *dev)
{
}

void netif_set_tso_max_segs(struct net_device *dev, unsigned int segs)
{
}

void netif_set_tso_max_size(struct net_device *dev, unsigned int size)
{
}

bool disable_work(struct work_struct *work)
{
	return cancel_work_sync(work);
}

bool disable_work_sync(struct work_struct *work)
{
	return cancel_work_sync(work);
}

bool enable_work(struct work_struct *work)
{
	return false;
}

// no firmware files: a driver that can do without says so and goes on. (Not through <linux/firmware.h>: whether
// that header declares these or defines them empty depends on the module's configuration.)
int firmware_request_nowarn(const void **fw, const char *name, struct device *device);
int firmware_request_nowarn(const void **fw, const char *name, struct device *device)
{
	*fw = NULL;
	return -ENOENT;
}

void release_firmware(const void *fw);
void release_firmware(const void *fw)
{
}
