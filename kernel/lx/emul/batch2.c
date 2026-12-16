// More of what Linux network drivers ask for: string and bit helpers, locks that do nothing on one thread, memory
// helpers, ids, and the MII code of Linux itself (drivers/net/mii.c, compiled unchanged).
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/io.h>
#include <linux/netdevice.h>
#include <linux/string.h>
#include <linux/slab.h>
#include <linux/mm.h>
#include <linux/vmalloc.h>
#include <linux/idr.h>
#include <linux/ratelimit.h>
#include <linux/delay.h>
#include <linux/jiffies.h>
#include <linux/timer.h>
#include <linux/moduleparam.h>
#include <linux/kref.h>
#include <linux/device.h>
#include <linux/rcupdate.h>
#include <linux/workqueue.h>
#include <linux/seq_file.h>
#include "derp.h"

#include "drivers/net/mii.c"

int strcmp(const char *a, const char *b)
{
	while (*a && *a == *b) {
		a++;
		b++;
	}
	return (unsigned char)*a - (unsigned char)*b;
}

int strncmp(const char *a, const char *b, __kernel_size_t n)
{
	while (n && *a && *a == *b) {
		a++;
		b++;
		n--;
	}
	return n ? (unsigned char)*a - (unsigned char)*b : 0;
}

unsigned int __sw_hweight32(unsigned int w)
{
	unsigned int n = 0;

	for (; w; w &= w - 1)
		n++;
	return n;
}

unsigned long __sw_hweight64(__u64 w)
{
	unsigned long n = 0;

	for (; w; w &= w - 1)
		n++;
	return n;
}

int ___ratelimit(struct ratelimit_state *state, const char *name)
{
	return 1;
}

unsigned long __msecs_to_jiffies(const unsigned int m)
{
	return (m + 1000 / HZ - 1) / (1000 / HZ);
}

void kvfree(const void *memory)
{
	kfree(memory);
}

void *derp___kvmalloc_node_noprof(size_t size, gfp_t flags, int node) __asm__("__kvmalloc_node_noprof");
void *derp___kvmalloc_node_noprof(size_t size, gfp_t flags, int node)
{
	return kzalloc(size, flags);
}

// ---- ids: the smallest free number, kept in a bitmap that grows
int ida_alloc_range(struct ida *ida, unsigned int min, unsigned int max, gfp_t flags)
{
	static unsigned long used[16];
	unsigned int n;

	for (n = min; n <= max && n < sizeof(used) * 8; n++)
		if (!(used[n / BITS_PER_LONG] >> (n % BITS_PER_LONG) & 1)) {
			used[n / BITS_PER_LONG] |= 1UL << (n % BITS_PER_LONG);
			return n;
		}
	return -ENOSPC;
}

void ida_free(struct ida *ida, unsigned int id)
{
}

// ---- single thread: nothing to lock, nothing to wait for
bool rtnl_is_locked(void)
{
	return true;
}

void derp_netif_tx_lock(struct net_device *dev) __asm__("netif_tx_lock");
void derp_netif_tx_lock(struct net_device *dev)
{
}

void derp_netif_tx_unlock(struct net_device *dev) __asm__("netif_tx_unlock");
void derp_netif_tx_unlock(struct net_device *dev)
{
}

void synchronize_rcu(void)
{
}

void derp_synchronize_rcu(void) __asm__("synchronize_rcu_expedited");
void derp_synchronize_rcu(void)
{
}

int timer_shutdown_sync(struct timer_list *timer)
{
	return timer_delete_sync(timer);
}

signed long schedule_timeout_uninterruptible(signed long timeout)
{
	msleep(jiffies_to_msecs(timeout));
	return 0;
}

void __flush_workqueue(struct workqueue_struct *queue)
{
}

void napi_enable_locked(struct napi_struct *napi)
{
	napi_enable(napi);
}

int derp_device_set_wakeup_enable(struct device *dev, bool enable) __asm__("device_set_wakeup_enable");
int derp_device_set_wakeup_enable(struct device *dev, bool enable)
{
	return 0;
}

void put_device(struct device *dev)
{
}

void warn_bogus_irq_restore(void)
{
}

// ---- devices and PCI
void __iomem *pcim_iomap(struct pci_dev *dev, int bar, unsigned long max)
{
	return pci_iomap(dev, bar, max); // also port BARs (tulip)
}

struct pci_dev *pci_get_device(unsigned int vendor, unsigned int device, struct pci_dev *from)
{
	return NULL;
}

int pci_msix_vec_count(struct pci_dev *dev)
{
	return -EINVAL;
}

int derp_pci_sriov_get_totalvfs(struct pci_dev *dev) __asm__("pci_sriov_get_totalvfs");
int derp_pci_sriov_get_totalvfs(struct pci_dev *dev)
{
	return 0;
}

// ---- data
const struct kernel_param_ops param_ops_bool = { };
