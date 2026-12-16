// Batch 11: the last one or two functions that nearly complete modules ask for.
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/io.h>
#include <linux/skbuff.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/hrtimer.h>
#include <linux/seq_file.h>
#include <linux/interrupt.h>
#include <linux/moduleparam.h>
#include <linux/ioport.h>
#include "derp.h"

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

LX(struct sk_buff *, slab_build_skb, (void *data)) { return napi_build_skb(data, 0); }
LX(void, pcim_iounmap_region, (struct pci_dev *dev, int bar)) { }
LX(bool, hrtimer_active, (const struct hrtimer *timer)) { return false; }
LX(u64, hrtimer_forward, (struct hrtimer *timer, ktime_t now, ktime_t interval)) { return 0; }
LX(ktime_t, hrtimer_cb_get_time, (struct hrtimer *timer)) { return 0; }
LX(struct sk_buff *, skb_realloc_headroom, (struct sk_buff *skb, unsigned int headroom))
{
	struct sk_buff *copy = alloc_skb(headroom + skb->len, GFP_ATOMIC);

	if (!copy)
		return NULL;
	skb_reserve(copy, headroom);
	skb_put_data(copy, skb->data, skb->len);
	copy->dev = skb->dev;
	copy->protocol = skb->protocol;
	return copy;
}

const struct kernel_param_ops param_ops_byte = { };
const struct kernel_param_ops param_ops_long = { };

LX(char *, strcat, (char *dest, const char *src)) { strcpy(dest + strlen(dest), src); return dest; }
LX(char *, strstr, (const char *s1, const char *s2))
{
	size_t n = strlen(s2);

	if (!n)
		return (char *)s1;
	for (; *s1; s1++)
		if (!strncmp(s1, s2, n))
			return (char *)s1;
	return NULL;
}

struct resource derp_iomem_resource __asm__("iomem_resource");
struct resource derp_iomem_resource = { .name = "PCI mem", .start = 0, .end = -1, .flags = IORESOURCE_MEM };

LX(u16, pci_find_next_ext_capability, (struct pci_dev *dev, u16 start, int cap)) { return 0; }
LX(void, yield, (void)) { }
LX(void, native_io_delay, (void)) { udelay(1); }
LX(void, do_trace_rdpmc, (u32 counter, u64 value, u64 error)) { }
LX(__wsum, csum_partial_copy_nocheck, (const void *src, void *dst, int len))
{
	memcpy(dst, src, len);
	return csum_partial(dst, len, 0);
}

LX(int, dev_alloc_name, (struct net_device *dev, const char *name)) { strscpy(dev->name, "eth0", sizeof(dev->name)); return 0; }
LX(int, register_netdevice, (struct net_device *dev)) { return register_netdev(dev); }
LX(int, devm_register_netdev, (struct device *dev, struct net_device *ndev)) { return register_netdev(ndev); }

LX(int, seq_open, (struct file *file, const struct seq_operations *op)) { return -ENOSYS; }
LX(int, seq_release, (struct inode *inode, struct file *file)) { return 0; }
LX(bool, pcie_relaxed_ordering_enabled, (struct pci_dev *dev)) { return false; }
LX(int, pci_reenable_device, (struct pci_dev *dev)) { return 0; }
LX(unsigned int, irq_get_nr_irqs, (void)) { return 16; }
LX(void, devm_free_irq, (struct device *dev, unsigned int irq, void *dev_id)) { free_irq(irq, dev_id); }
LX(void, ioread32_rep, (const void __iomem *port, void *buf, unsigned long count))
{
	u32 *out = buf;

	while (count--)
		*out++ = ioread32((void __iomem *)port);
}
LX(void, iowrite32_rep, (void __iomem *port, const void *buf, unsigned long count))
{
	const u32 *in = buf;

	while (count--)
		iowrite32(*in++, port);
}
LX(void __iomem *, ioport_map, (unsigned long port, unsigned int nr)) { return (void __iomem *)port; }
LX(int, hex_dump_to_buffer, (const void *buf, size_t len, int rowsize, int groupsize, char *linebuf, size_t linebuflen, bool ascii))
{
	if (linebuflen)
		linebuf[0] = 0;
	return 0;
}
