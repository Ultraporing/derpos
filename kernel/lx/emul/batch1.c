// The functions most network drivers of Linux ask for beyond the Intel ones (counted by `derptool lxbuild all`):
// register access, PCI helpers, packets, waiting, tasklets, and the parts of Linux that DerpOS does not offer and
// answers politely (debugfs, devlink, SR-IOV, firmware files).
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/io.h>
#include <linux/netdevice.h>
#include <linux/skbuff.h>
#include <linux/etherdevice.h>
#include <linux/interrupt.h>
#include <linux/completion.h>
#include <linux/wait.h>
#include <linux/workqueue.h>
#include <linux/timer.h>
#include <linux/debugfs.h>
#include <linux/seq_file.h>
#include <linux/dynamic_queue_limits.h>
#include <linux/uaccess.h>
#include <linux/crash_dump.h>
#include <net/net_namespace.h>
#include <net/devlink.h>
#include "derp.h"

// ---- registers: an address below 64 KiB is a port, anything else memory (DerpOS maps all memory one to one)
static bool is_port(const void __iomem *address)
{
	return (unsigned long)address < 0x10000;
}

unsigned int ioread8(const void __iomem *address)
{
	if (is_port(address)) {
		u8 value;

		asm volatile("inb %w1, %b0" : "=a"(value) : "Nd"((u16)(unsigned long)address));
		return value;
	}
	return *(volatile u8 *)address;
}

unsigned int ioread16(const void __iomem *address)
{
	if (is_port(address)) {
		u16 value;

		asm volatile("inw %w1, %w0" : "=a"(value) : "Nd"((u16)(unsigned long)address));
		return value;
	}
	return *(volatile u16 *)address;
}

u32 ioread32(const void __iomem *address)
{
	if (is_port(address)) {
		u32 value;

		asm volatile("inl %w1, %0" : "=a"(value) : "Nd"((u16)(unsigned long)address));
		return value;
	}
	return *(volatile u32 *)address;
}

void iowrite8(u8 value, void __iomem *address)
{
	if (is_port(address))
		asm volatile("outb %b0, %w1" : : "a"(value), "Nd"((u16)(unsigned long)address));
	else
		*(volatile u8 *)address = value;
}

void iowrite16(u16 value, void __iomem *address)
{
	if (is_port(address))
		asm volatile("outw %w0, %w1" : : "a"(value), "Nd"((u16)(unsigned long)address));
	else
		*(volatile u16 *)address = value;
}

void iowrite32(u32 value, void __iomem *address)
{
	if (is_port(address))
		asm volatile("outl %0, %w1" : : "a"(value), "Nd"((u16)(unsigned long)address));
	else
		*(volatile u32 *)address = value;
}

// ---- PCI
int pci_read_config_dword(const struct pci_dev *dev, int where, u32 *value)
{
	extern unsigned int lx_pci_index(const struct pci_dev *dev);

	if (where < 0 || where > 4092 || where & 3) {
		*value = ~0U;
		return PCIBIOS_BAD_REGISTER_NUMBER;
	}
	*value = dk_pci_read(lx_pci_index(dev), where);
	return 0;
}

int pci_write_config_dword(const struct pci_dev *dev, int where, u32 value)
{
	extern unsigned int lx_pci_index(const struct pci_dev *dev);

	if (where < 0 || where > 4092 || where & 3)
		return PCIBIOS_BAD_REGISTER_NUMBER;
	dk_pci_write(lx_pci_index(dev), where, value);
	return 0;
}

int pci_request_regions(struct pci_dev *dev, const char *name)
{
	return 0;
}

void pci_release_regions(struct pci_dev *dev)
{
}

void pci_free_irq_vectors(struct pci_dev *dev)
{
}

struct pci_dev *pci_dev_get(struct pci_dev *dev)
{
	return dev;
}

void pci_dev_put(struct pci_dev *dev)
{
}

// where the extended capability `cap` is in configuration space (from 0x100), 0 if there is none
u16 pci_find_ext_capability(struct pci_dev *dev, int cap)
{
	extern unsigned int lx_pci_index(const struct pci_dev *dev);
	unsigned int at = 0x100, left = 48;

	while (at >= 0x100 && at < 0x1000 && left--) {
		u32 header = dk_pci_read(lx_pci_index(dev), at);

		if (header == 0 || header == ~0U)
			return 0;
		if ((header & 0xffff) == cap)
			return at;
		at = header >> 20 & 0xffc;
	}
	return 0;
}

// no virtual functions
int derp_pci_enable_sriov(struct pci_dev *dev, int numvfs) __asm__("pci_enable_sriov");
int derp_pci_enable_sriov(struct pci_dev *dev, int numvfs)
{
	return -ENOSYS;
}

void derp_pci_disable_sriov(struct pci_dev *dev) __asm__("pci_disable_sriov");
void derp_pci_disable_sriov(struct pci_dev *dev)
{
}

int derp_pci_num_vf(struct pci_dev *dev) __asm__("pci_num_vf");
int derp_pci_num_vf(struct pci_dev *dev)
{
	return 0;
}

int derp_pci_vfs_assigned(struct pci_dev *dev) __asm__("pci_vfs_assigned");
int derp_pci_vfs_assigned(struct pci_dev *dev)
{
	return 0;
}

// ---- memory
void *devm_kmalloc(struct device *dev, size_t size, gfp_t flags)
{
	return kmalloc(size, flags | __GFP_ZERO);
}

void devm_kfree(struct device *dev, const void *memory)
{
	kfree(memory);
}

void *__kmalloc_large_noprof(size_t size, gfp_t flags)
{
	return kzalloc(size, flags);
}

void *kmemdup_noprof(const void *source, size_t length, gfp_t flags)
{
	void *copy = kmalloc(length, flags);

	if (copy)
		memcpy(copy, source, length);
	return copy;
}

unsigned long *bitmap_zalloc(unsigned int bits, gfp_t flags)
{
	return kzalloc(BITS_TO_LONGS(bits) * sizeof(long), flags);
}

void bitmap_free(const unsigned long *bitmap)
{
	kfree(bitmap);
}

unsigned long _find_first_bit(const unsigned long *address, unsigned long size)
{
	unsigned long i;

	for (i = 0; i < size; i++)
		if (address[i / BITS_PER_LONG] >> (i % BITS_PER_LONG) & 1)
			return i;
	return size;
}

unsigned long _find_first_zero_bit(const unsigned long *address, unsigned long size)
{
	unsigned long i;

	for (i = 0; i < size; i++)
		if (!(address[i / BITS_PER_LONG] >> (i % BITS_PER_LONG) & 1))
			return i;
	return size;
}

// drivers never get user pointers here
unsigned long _copy_from_user(void *to, const void __user *from, unsigned long n)
{
	memcpy(to, (const void __force *)from, n);
	return 0;
}

unsigned long _copy_to_user(void __user *to, const void *from, unsigned long n)
{
	memcpy((void __force *)to, from, n);
	return 0;
}

// ---- waiting: one thread, so waiting is looking at the clock
long schedule_timeout(long timeout)
{
	msleep(jiffies_to_msecs(timeout < 0 ? 1 : timeout));
	return 0;
}

void complete(struct completion *done)
{
	done->done++;
}

void complete_all(struct completion *done)
{
	done->done = 1000000;
}

unsigned long wait_for_completion_timeout(struct completion *done, unsigned long timeout)
{
	unsigned long end = jiffies + timeout;

	while (!done->done) {
		if (time_after_eq(jiffies, end))
			return 0;
		msleep(1);
	}
	done->done--;
	return end - jiffies ? end - jiffies : 1;
}

void __init_waitqueue_head(struct wait_queue_head *queue, const char *name, struct lock_class_key *key)
{
	INIT_LIST_HEAD(&queue->head);
}

void __init_swait_queue_head(struct swait_queue_head *queue, const char *name, struct lock_class_key *key)
{
	INIT_LIST_HEAD(&queue->task_list);
}

void init_wait_entry(struct wait_queue_entry *entry, int flags)
{
	entry->flags = flags;
	entry->private = NULL;
	entry->func = NULL;
	INIT_LIST_HEAD(&entry->entry);
}

long prepare_to_wait_event(struct wait_queue_head *queue, struct wait_queue_entry *entry, int state)
{
	return 0;
}

void finish_wait(struct wait_queue_head *queue, struct wait_queue_entry *entry)
{
}

// nobody sleeps on a queue: whoever waits looks at its condition
int __wake_up(struct wait_queue_head *queue, unsigned int mode, int nr, void *key)
{
	return 0;
}

struct workqueue_struct *alloc_workqueue_noprof(const char *format, unsigned int flags, int max_active, ...)
{
	static int dummy;

	return (struct workqueue_struct *)&dummy;
}

void destroy_workqueue(struct workqueue_struct *queue)
{
}

void derp_flush_workqueue(struct workqueue_struct *queue) __asm__("flush_workqueue");
void derp_flush_workqueue(struct workqueue_struct *queue)
{
}

// ---- tasklets run from lx_run
static struct tasklet_struct *tasklets[16];

void tasklet_setup(struct tasklet_struct *t, void (*callback)(struct tasklet_struct *))
{
	t->next = NULL;
	t->state = 0;
	atomic_set(&t->count, 0);
	t->callback = callback;
	t->use_callback = true;
	t->data = 0;
}

void __tasklet_schedule(struct tasklet_struct *t)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(tasklets); i++)
		if (tasklets[i] == t)
			return;
	for (i = 0; i < ARRAY_SIZE(tasklets); i++)
		if (!tasklets[i]) {
			tasklets[i] = t;
			return;
		}
}

void tasklet_kill(struct tasklet_struct *t)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(tasklets); i++)
		if (tasklets[i] == t)
			tasklets[i] = NULL;
}

void lx_tasklets_run(void)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(tasklets); i++) {
		struct tasklet_struct *t = tasklets[i];

		if (t) {
			tasklets[i] = NULL;
			clear_bit(TASKLET_STATE_SCHED, &t->state);
			if (t->use_callback)
				t->callback(t);
			else
				t->func(t->data);
		}
	}
}

extern int mod_timer(struct timer_list *timer, unsigned long expires);
void add_timer(struct timer_list *timer)
{
	mod_timer(timer, timer->expires);
}

// interrupts are polled: they are never really off, a handler that is "disabled" is simply not asked (see work.c)
extern void lx_irq_enable(unsigned int irq, int on);
void enable_irq(unsigned int irq)
{
	lx_irq_enable(irq, 1);
}

void disable_irq(unsigned int irq)
{
	lx_irq_enable(irq, 0);
}

// ---- packets
void derp_consume_skb(struct sk_buff *skb) __asm__("consume_skb");
void derp_consume_skb(struct sk_buff *skb)
{
	dev_kfree_skb_any_reason(skb, SKB_CONSUMED);
}

void *skb_push(struct sk_buff *skb, unsigned int length)
{
	skb->data -= length;
	skb->len += length;
	return skb->data;
}

void *skb_pull(struct sk_buff *skb, unsigned int length)
{
	if (length > skb->len)
		return NULL;
	skb->len -= length;
	return skb->data += length;
}

void derp_skb_clone_tx_timestamp(struct sk_buff *skb) __asm__("skb_clone_tx_timestamp");
void derp_skb_clone_tx_timestamp(struct sk_buff *skb)
{
}

bool derp_skb_might_realloc(const struct sk_buff *skb) __asm__("skb_might_realloc");
bool derp_skb_might_realloc(const struct sk_buff *skb)
{
	return false;
}

void skb_dump(const char *level, const struct sk_buff *skb, bool full_pkt)
{
}

int netif_rx(struct sk_buff *skb)
{
	// eth_type_trans has taken the Ethernet header off the front: the frame starts at the MAC header
	lx_net_deliver(skb, skb_mac_header(skb), skb->len + ETH_HLEN);
	derp_consume_skb(skb);
	return NET_RX_SUCCESS;
}

int netif_receive_skb(struct sk_buff *skb)
{
	return netif_rx(skb);
}

void netif_schedule_queue(struct netdev_queue *queue)
{
}

void __napi_schedule_irqoff(struct napi_struct *napi)
{
	__napi_schedule(napi);
}

int derp_dev_close(struct net_device *dev) __asm__("dev_close");
int derp_dev_close(struct net_device *dev)
{
	return 0;
}

int register_netdevice_notifier(struct notifier_block *nb)
{
	return 0;
}

int unregister_netdevice_notifier(struct notifier_block *nb)
{
	return 0;
}

int netif_get_num_default_rss_queues(void)
{
	return 1;
}

void dev_get_tstats64(struct net_device *dev, struct rtnl_link_stats64 *stats)
{
	memset(stats, 0, sizeof(*stats));
}

// byte queue limits: the hardware queue is never held back
void dql_reset(struct dql *dql)
{
	memset(dql, 0, offsetof(struct dql, slack_start_time));
	dql->limit = 1 << 30;
}

void dql_completed(struct dql *dql, unsigned int count)
{
	dql->num_completed += count;
}

// ---- what DerpOS does not offer
struct dentry *derp_debugfs_create_dir(const char *name, struct dentry *parent) __asm__("debugfs_create_dir");
struct dentry *derp_debugfs_create_dir(const char *name, struct dentry *parent)
{
	return ERR_PTR(-ENODEV);
}

struct dentry *derp_debugfs_create_file_full(const char *name, umode_t mode, struct dentry *parent, void *data,
					     const void *aux, const struct file_operations *fops) __asm__("debugfs_create_file_full");
struct dentry *derp_debugfs_create_file_full(const char *name, umode_t mode, struct dentry *parent, void *data,
					     const void *aux, const struct file_operations *fops)
{
	return ERR_PTR(-ENODEV);
}

void derp_debugfs_remove(struct dentry *dentry) __asm__("debugfs_remove");
void derp_debugfs_remove(struct dentry *dentry)
{
}

int single_open(struct file *file, int (*show)(struct seq_file *, void *), void *data)
{
	return -ENODEV;
}

int single_release(struct inode *inode, struct file *file)
{
	return 0;
}

ssize_t seq_read(struct file *file, char __user *buffer, size_t size, loff_t *offset)
{
	return -ENODEV;
}

loff_t seq_lseek(struct file *file, loff_t offset, int whence)
{
	return -ENODEV;
}

void seq_printf(struct seq_file *file, const char *format, ...)
{
}

struct devlink_stub {
	char private[0] __aligned(64);
};

struct devlink *devlink_alloc_ns(const struct devlink_ops *ops, size_t size, struct net *net, struct device *dev)
{
	return kzalloc(64 + size, GFP_KERNEL);
}

void *devlink_priv(struct devlink *devlink)
{
	return (char *)devlink + 64;
}

void devlink_free(struct devlink *devlink)
{
	kfree(devlink);
}

void devlink_register(struct devlink *devlink)
{
}

void devlink_unregister(struct devlink *devlink)
{
}

int derp_request_firmware(const void **fw, const char *name, struct device *device) __asm__("request_firmware");
int derp_request_firmware(const void **fw, const char *name, struct device *device)
{
	*fw = NULL;
	return -ENOENT;
}

unsigned long long elfcorehdr_addr = ELFCORE_ADDR_MAX;
struct net init_net;
