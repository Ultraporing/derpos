// What the igb and igc drivers import beyond e1000e. XDP, traffic shaping, flow rules and I2C sensors are not
// offered.
#include <linux/pci.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/skbuff.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <linux/hrtimer.h>
#include <linux/ktime.h>
#include <linux/mutex.h>
#include <linux/filter.h>
#include <linux/i2c.h>
#include <linux/i2c-algo-bit.h>
#include <linux/sched/clock.h>
#include <linux/rtnetlink.h>
#include <net/xdp.h>
#include <net/xdp_sock_drv.h>
#include "derp.h"

DEFINE_STATIC_KEY_FALSE(bpf_master_redirect_enabled_key);
DEFINE_STATIC_KEY_FALSE(bpf_stats_enabled_key);
bool static_key_initialized = true;

void __mutex_init(struct mutex *lock, const char *name, struct lock_class_key *key)
{
}

unsigned long long sched_clock(void)
{
	return dk_time_ms() * NSEC_PER_MSEC;
}

ktime_t ktime_get(void)
{
	return ms_to_ktime(dk_time_ms());
}

void set_normalized_timespec64(struct timespec64 *time, time64_t seconds, s64 nanoseconds)
{
	while (nanoseconds >= NSEC_PER_SEC) {
		nanoseconds -= NSEC_PER_SEC;
		seconds++;
	}
	while (nanoseconds < 0) {
		nanoseconds += NSEC_PER_SEC;
		seconds--;
	}
	time->tv_sec = seconds;
	time->tv_nsec = nanoseconds;
}

// precise transmit times are not offered
void hrtimer_setup(struct hrtimer *timer, enum hrtimer_restart (*function)(struct hrtimer *), clockid_t clock,
		   enum hrtimer_mode mode)
{
}

int hrtimer_cancel(struct hrtimer *timer)
{
	return 0;
}

void hrtimer_start_range_ns(struct hrtimer *timer, ktime_t time, u64 range, const enum hrtimer_mode mode)
{
}

void __iomem *pci_iomap(struct pci_dev *dev, int bar, unsigned long max)
{
	// a port BAR: the cookie is the port number, which ioread and iowrite tell from memory by its size
	if (bar >= 0 && bar <= 5 && dev->resource[bar].flags & IORESOURCE_IO && dev->resource[bar].start < 0x10000)
		return (void __iomem *)(unsigned long)dev->resource[bar].start;
	return pci_ioremap_bar(dev, bar);
}

void pci_iounmap(struct pci_dev *dev, void __iomem *address)
{
}

bool pci_device_is_present(struct pci_dev *dev)
{
	return true;
}

void pcie_print_link_status(struct pci_dev *dev)
{
}

int netif_set_real_num_tx_queues(struct net_device *dev, unsigned int count)
{
	if (count < 1 || count > dev->num_tx_queues)
		return -EINVAL;
	dev->real_num_tx_queues = count;
	return 0;
}

int netif_set_real_num_rx_queues(struct net_device *dev, unsigned int count)
{
	return 0;
}

int netif_set_real_num_queues(struct net_device *dev, unsigned int tx, unsigned int rx)
{
	return netif_set_real_num_tx_queues(dev, tx);
}

void netif_tx_stop_all_queues(struct net_device *dev)
{
	unsigned int i;

	for (i = 0; i < dev->num_tx_queues; i++)
		set_bit(__QUEUE_STATE_DRV_XOFF, &dev->_tx[i].state);
}

int netdev_set_num_tc(struct net_device *dev, u8 count)
{
	return -EOPNOTSUPP;
}

void netdev_reset_tc(struct net_device *dev)
{
}

int netdev_set_tc_queue(struct net_device *dev, u8 tc, u16 count, u16 offset)
{
	return -EOPNOTSUPP;
}

void __netif_napi_del_locked(struct napi_struct *napi)
{
	napi_disable(napi);
}

void synchronize_net(void)
{
}

int __hw_addr_sync_dev(struct netdev_hw_addr_list *list, struct net_device *dev,
		       int (*sync)(struct net_device *, const unsigned char *),
		       int (*unsync)(struct net_device *, const unsigned char *))
{
	return 0;
}

void __hw_addr_unsync_dev(struct netdev_hw_addr_list *list, struct net_device *dev,
			  int (*unsync)(struct net_device *, const unsigned char *))
{
}

int eth_platform_get_mac_address(struct device *dev, u8 *address)
{
	return -ENODEV;
}

u32 eth_get_headlen(const struct net_device *dev, const void *data, u32 length)
{
	return min_t(u32, length, ETH_HLEN + 40);
}

void ethtool_puts(u8 **data, const char *text)
{
}

void kvfree_call_rcu(struct rcu_head *head, void *memory)
{
	dk_free(memory);
}

size_t kmalloc_size_roundup(size_t size)
{
	return size;
}

size_t ksize(const void *memory)
{
	return memory ? ((const size_t *)memory)[-2] : 0;
}

void *vmalloc_array_noprof(size_t count, size_t size)
{
	size_t bytes;

	return check_mul_overflow(count, size, &bytes) ? NULL : dk_alloc(bytes, PAGE_SIZE);
}

#undef bcmp
int bcmp(const void *a, const void *b, size_t length)
{
	const u8 *left = a, *right = b;

	while (length--)
		if (*left++ != *right++)
			return 1;
	return 0;
}

void *memchr_inv(const void *start, int c, size_t length)
{
	const u8 *byte = start;

	for (; length; byte++, length--)
		if (*byte != (u8)c)
			return (void *)byte;
	return NULL;
}

__wsum csum_partial(const void *data, int length, __wsum sum)
{
	const u8 *byte = data;
	u64 total = (__force u32)sum;
	int i;

	for (i = 0; i + 1 < length; i += 2)
		total += byte[i] | byte[i + 1] << 8;
	if (length & 1)
		total += byte[length - 1];
	while (total >> 32)
		total = (total & 0xffffffff) + (total >> 32);
	return (__force __wsum)(u32)total;
}

// DerpOS computes its checksums itself
int skb_checksum_help(struct sk_buff *skb)
{
	return -EINVAL;
}

int i2c_bit_add_bus(struct i2c_adapter *adapter)
{
	return -ENODEV;
}

void i2c_del_adapter(struct i2c_adapter *adapter)
{
}

s32 i2c_smbus_read_byte_data(const struct i2c_client *client, u8 command)
{
	return -ENODEV;
}

s32 i2c_smbus_write_byte_data(const struct i2c_client *client, u8 command, u8 value)
{
	return -ENODEV;
}

// no XDP program can be attached, so only the registration is ever reached
int __xdp_rxq_info_reg(struct xdp_rxq_info *info, struct net_device *dev, u32 queue, unsigned int napi,
		       u32 fragment_size)
{
	return 0;
}

void xdp_rxq_info_unreg(struct xdp_rxq_info *info)
{
}

void xdp_rxq_info_unreg_mem_model(struct xdp_rxq_info *info)
{
}

bool xdp_rxq_info_is_reg(struct xdp_rxq_info *info)
{
	return false;
}

int xdp_rxq_info_reg_mem_model(struct xdp_rxq_info *info, enum xdp_mem_type type, void *allocator)
{
	return 0;
}

void xdp_features_set_redirect_target(struct net_device *dev, bool support)
{
}

void xdp_features_clear_redirect_target(struct net_device *dev)
{
}
