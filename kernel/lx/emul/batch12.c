// Batch 12: what tg3, asix, bnx2x, enic, niu, netxen and the like need beyond the earlier batches. Offloads that
// DerpOS has no use for answer "not supported"; the string, checksum and PCI helpers are real.
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/skbuff.h>
#include <linux/netdevice.h>
#include <linux/phy.h>
#include <linux/ethtool.h>
#include <linux/crc32c.h>
#include <linux/workqueue.h>
#include <linux/slab.h>
#include "derp.h"

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- frames
LX(void *, __napi_alloc_frag_align, (unsigned int fragsz, unsigned int align_mask)) { return kmalloc(fragsz + (~align_mask & 63), GFP_ATOMIC); }
LX(struct sk_buff *, __skb_gso_segment, (struct sk_buff *skb, netdev_features_t features, bool tx_path)) { return ERR_PTR(-EOPNOTSUPP); }
LX(bool, skb_gso_validate_mac_len, (const struct sk_buff *skb, unsigned int len)) { return true; }
LX(struct sk_buff *, skb_copy, (const struct sk_buff *skb, gfp_t gfp))
{
	struct sk_buff *copy = alloc_skb(skb->len + skb_headroom(skb), gfp);

	if (!copy)
		return NULL;
	skb_reserve(copy, skb_headroom(skb));
	skb_put_data(copy, skb->data, skb->len);
	copy->dev = skb->dev;
	copy->protocol = skb->protocol;
	return copy;
}
LX(struct sk_buff *, __pskb_copy_fclone, (struct sk_buff *skb, int headroom, gfp_t gfp, bool fclone)) { return skb_copy(skb, gfp); }
LX(void, tcp_gro_complete, (struct sk_buff *skb)) { }
LX(__wsum, skb_checksum, (const struct sk_buff *skb, int offset, int len, __wsum csum))
{
	u8 *copy = kmalloc(len, GFP_ATOMIC);

	if (!copy)
		return csum;
	skb_copy_bits(skb, offset, copy, len);
	csum = csum_partial(copy, len, csum);
	kfree(copy);
	return csum;
}
LX(void *, tso_build_hdr, (void *skb, void *hdr, void *tso, int size, bool is_last)) { return NULL; }
LX(void *, tso_build_data, (void *skb, void *tso, int size)) { return NULL; }
LX(int, tso_start, (void *skb, void *tso)) { return 0; }
LX(void, __gro_flush, (void *gro, bool flush_old)) { }
LX(void *, secpath_set, (struct sk_buff *skb)) { return NULL; }
LX(void *, metadata_dst_alloc, (u8 optslen, int type, gfp_t flags)) { return kzalloc(256, flags); }
LX(void, call_switchdev_notifiers, (unsigned long val, void *dev, void *info, void *extack)) { }
LX(int, register_switchdev_notifier, (void *nb)) { return 0; }
LX(int, unregister_switchdev_notifier, (void *nb)) { return 0; }
LX(int, register_switchdev_blocking_notifier, (void *nb)) { return 0; }
LX(int, unregister_switchdev_blocking_notifier, (void *nb)) { return 0; }
LX(int, register_inetaddr_notifier, (void *nb)) { return 0; }
LX(int, unregister_inetaddr_notifier, (void *nb)) { return 0; }
LX(int, register_fib_notifier, (void *net, void *nb, void *cb, void *extack)) { return 0; }
LX(int, unregister_fib_notifier, (void *net, void *nb)) { return 0; }
LX(int, call_netdevice_notifiers, (unsigned long val, void *dev)) { return 0; }
LX(void, unregister_netdevice_queue, (void *dev, void *head)) { unregister_netdev(dev); }
LX(void, unregister_netdevice_many, (void *head)) { }
LX(int, __dev_queue_xmit, (struct sk_buff *skb, void *sb_dev)) { kfree_skb(skb); return -ENETDOWN; }
LX(int, eth_prepare_mac_addr_change, (void *dev, void *addr)) { return 0; }
LX(void, eth_commit_mac_addr_change, (void *dev, void *addr)) { }
LX(int, dev_addr_add, (void *dev, const unsigned char *addr, unsigned char addr_type)) { return 0; }
LX(int, dev_addr_del, (void *dev, const unsigned char *addr, unsigned char addr_type)) { return 0; }
LX(int, netdev_upper_dev_link, (void *dev, void *upper, void *extack)) { return -EOPNOTSUPP; }
LX(void, netdev_upper_dev_unlink, (void *dev, void *upper)) { }
LX(void *, netdev_upper_get_next_dev_rcu, (void *dev, void **iter)) { return NULL; }
LX(void, netif_stacked_transfer_operstate, (const void *rootdev, void *dev)) { }
LX(void, dcbnl_cee_notify, (void *dev, int event, int cmd, u32 seq, u32 portid)) { }
LX(void *, neigh_lookup, (void *tbl, const void *pkey, void *dev)) { return NULL; }
LX(unsigned long, clock_t_to_jiffies, (unsigned long x)) { return x * (HZ / 100); }
LX(u32, flow_get_u32_dst, (const void *flow)) { return 0; }
LX(u32, flow_get_u32_src, (const void *flow)) { return 0; }
LX(int, nla_put, (struct sk_buff *skb, int attrtype, int attrlen, const void *data)) { return -EMSGSIZE; }
LX(void, flow_rule_match_enc_ip, (const void *rule, void *out)) { }
LX(void, flow_rule_match_enc_control, (const void *rule, void *out)) { }
LX(void *, flow_block_cb_alloc, (void *cb, void *ident, void *priv, void *release)) { return NULL; }
LX(void, flow_block_cb_free, (void *cb)) { }
LX(void *, flow_indr_block_cb_alloc, (void *cb, void *cb_ident, void *cb_priv, void *release, void *bo, void *dev, void *sch, void *info, void *cleanup)) { return NULL; }
LX(int, ethtool_rx_flow_rule_create, (void *input, void *rule)) { return -EOPNOTSUPP; }
LX(void, ethtool_rx_flow_rule_destroy, (void *flow)) { }
LX(void, ethtool_forced_speed_maps_init, (void *maps, u32 size)) { }
LX(int, netif_enable_cpu_rmap, (void *dev, unsigned int num_irqs)) { return 0; }
LX(void, netif_set_affinity_auto, (void *dev)) { }
LX(void, xdp_set_features_flag, (void *dev, u64 val)) { }
LX(struct sk_buff *, xdp_build_skb_from_buff, (const void *xdp)) { return NULL; }
LX(struct sk_buff *, xdp_build_skb_from_frame, (void *xdpf, void *dev)) { return NULL; }

// ---- PHY helpers the own phy.c does not carry
LX(int, phy_mii_ioctl, (void *phydev, void *ifr, int cmd)) { return -EOPNOTSUPP; }
LX(int, phy_ethtool_ksettings_get, (void *phydev, void *cmd)) { return 0; }
LX(int, phy_ethtool_ksettings_set, (void *phydev, const void *cmd)) { return 0; }
LX(bool, phy_validate_pause, (void *phydev, void *pp)) { return true; }
LX(int, genphy_resume, (void *phydev)) { return 0; }
LX(void, phy_ethtool_get_wol, (void *phydev, void *wol)) { }
LX(int, of_get_mac_address, (void *node, u8 *mac)) { return -ENODEV; }
LX(int, __of_parse_phandle_with_args, (const void *node, const char *list, const char *cells, int count, int index, void *out)) { return -ENOENT; }
LX(int, phylink_ethtool_ksettings_get, (void *pl, void *kset)) { return -EOPNOTSUPP; }
LX(void, phylink_ethtool_get_pauseparam, (void *pl, void *pause)) { }
LX(int, phylink_ethtool_set_pauseparam, (void *pl, void *pause)) { return -EOPNOTSUPP; }
LX(int, net_selftest, (void *dev, void *etest, u64 *buf)) { return 0; }
LX(int, net_selftest_get_count, (void)) { return 0; }
LX(void, net_selftest_get_strings, (u8 *data)) { }

// ---- PCI, memory, strings, checksums, sorting
LX(void, pcie_capability_clear_and_set_word_unlocked, (struct pci_dev *dev, int pos, u16 clear, u16 set))
{
	u16 value;

	if (!pcie_capability_read_word(dev, pos, &value))
		pcie_capability_write_word(dev, pos, (value & ~clear) | set);
}
LX(int, pci_request_region, (struct pci_dev *dev, int bar, const char *name)) { return 0; }
LX(bool, pci_msix_can_alloc_dyn, (struct pci_dev *dev)) { return false; }
LX(void, pci_restore_msi_state, (struct pci_dev *dev)) { }
LX(int, pci_sriov_configure_simple, (struct pci_dev *dev, int nr_virtfn)) { return -ENOSYS; }
LX(void *, devm_ioremap_wc, (struct device *dev, unsigned long long start, unsigned long size)) { return (void *)start; }
LX(void *, vzalloc_node_noprof, (unsigned long size, int node)) { return kzalloc(size, GFP_KERNEL); }
LX(unsigned long *, devm_bitmap_zalloc, (struct device *dev, unsigned int nbits, gfp_t flags)) { return kcalloc(BITS_TO_LONGS(nbits), sizeof(long), flags); }
LX(char *, devm_kasprintf, (struct device *dev, gfp_t gfp, const char *fmt, ...)) { return kstrdup(fmt, gfp); }
LX(char *, kasprintf, (gfp_t gfp, const char *fmt, ...)) { return kstrdup(fmt, gfp); }
LX(int, __devm_add_action, (struct device *dev, void (*action)(void *), void *data, const char *name)) { return 0; }
LX(int, strncasecmp, (const char *s1, const char *s2, size_t len))
{
	while (len--) {
		int a = tolower(*s1++), b = tolower(*s2++);

		if (a != b || !a)
			return a - b;
	}
	return 0;
}
LX(char *, strncat, (char *dest, const char *src, size_t count))
{
	char *tmp = dest + strlen(dest);

	while (count-- && *src)
		*tmp++ = *src++;
	*tmp = 0;
	return dest;
}
LX(char *, stpcpy, (char *dest, const char *src)) { size_t n = strlen(src); memcpy(dest, src, n + 1); return dest + n; }
LX(size_t, strnlen, (const char *s, size_t count))
{
	const char *sc = s;

	while (count-- && *sc)
		sc++;
	return sc - s;
}
LX(u32, crc32c, (u32 crc, const void *p, unsigned int len))
{
	const u8 *data = p;

	while (len--) {
		crc ^= *data++;
		for (int i = 0; i < 8; i++)
			crc = crc & 1 ? (crc >> 1) ^ 0x82F63B78 : crc >> 1;
	}
	return crc;
}
LX(u16, crc_ccitt, (u16 crc, const u8 *buffer, size_t len))
{
	while (len--) {
		crc ^= (u16)*buffer++ << 8;
		for (int i = 0; i < 8; i++)
			crc = crc & 0x8000 ? (crc << 1) ^ 0x1021 : crc << 1;
	}
	return crc;
}
LX(int, __bitmap_intersects, (const unsigned long *a, const unsigned long *b, unsigned int bits))
{
	for (unsigned int i = 0; i < bits; i++)
		if ((a[i / 64] & b[i / 64]) >> (i % 64) & 1)
			return 1;
	return 0;
}
const unsigned char derp_ctype[256] __asm__("_ctype") = {
	[0 ... 8] = 32, [9 ... 13] = 8, [14 ... 31] = 32, [32] = 0x80 | 16, [33 ... 47] = 16, [48 ... 57] = 4,
	[58 ... 64] = 16, [65 ... 70] = 1 | 64, [71 ... 90] = 1, [91 ... 96] = 16, [97 ... 102] = 2 | 64, [103 ... 122] = 2,
	[123 ... 126] = 16, [127] = 32,
};
LX(void, sort, (void *base, size_t num, size_t size, int (*cmp)(const void *, const void *), void (*swap)(void *, void *, int)))
{
	char *a = base, tmp[64];

	// insertion sort: the tables are short
	for (size_t i = 1; i < num && size <= sizeof(tmp); i++)
		for (size_t j = i; j > 0 && cmp(a + (j - 1) * size, a + j * size) > 0; j--) {
			memcpy(tmp, a + (j - 1) * size, size);
			memcpy(a + (j - 1) * size, a + j * size, size);
			memcpy(a + j * size, tmp, size);
		}
}
LX(int, static_key_count, (void *key)) { return 0; }
LX(bool, rcuref_get_slowpath, (void *ref)) { return true; }
LX(unsigned int, work_busy, (struct work_struct *work)) { return 0; }
LX(bool, mod_delayed_work_on, (int cpu, void *wq, struct delayed_work *dwork, unsigned long delay)) { return queue_delayed_work_on(cpu, wq, dwork, delay); }
LX(void, drain_workqueue, (void *wq)) { }
LX(long, wait_for_completion_interruptible_timeout, (struct completion *x, unsigned long timeout)) { return wait_for_completion_timeout(x, timeout); }
LX(unsigned long long, ktime_get_seconds, (void)) { return dk_time_ms() / 1000; }
LX(void, kernel_param_lock, (void *mod)) { }
LX(void, kernel_param_unlock, (void *mod)) { }
LX(int, arch_phys_wc_add, (unsigned long base, unsigned long size)) { return 0; }
LX(void, arch_phys_wc_del, (int handle)) { }
LX(int, sysfs_create_link, (void *kobj, void *target, const char *name)) { return 0; }
LX(void, sysfs_remove_link, (void *kobj, const char *name)) { }
LX(int, device_create_bin_file, (void *dev, const void *attr)) { return 0; }
LX(void, device_remove_bin_file, (void *dev, const void *attr)) { }
LX(void, debugfs_create_bool, (const char *name, unsigned short mode, void *parent, bool *value)) { }
LX(long long, fixed_size_llseek, (void *file, long long offset, int whence, long long size)) { return -ESPIPE; }
LX(void *, memdup_user_nul, (const void *src, size_t len)) { return ERR_PTR(-EFAULT); }
LX(void, _dev_alert, (const void *dev, const char *fmt, ...)) { }
LX(void, _raw_read_lock, (void *lock)) { }
LX(unsigned long, _raw_write_lock_irqsave, (void *lock)) { return 0; }
LX(void, _raw_write_unlock_irqrestore, (void *lock, unsigned long flags)) { }
LX(void, in_dev_finish_destroy, (void *in_dev)) { }
LX(void, in6_dev_finish_destroy, (void *idev)) { }
void *derp_ipv6_stub __asm__("ipv6_stub");
void *derp_ipv6_stub;
unsigned long long derp_jiffies_64 __asm__("jiffies_64");
unsigned long long derp_jiffies_64;
cpumask_t derp_cpu_online_mask __asm__("__cpu_online_mask");
cpumask_t derp_cpu_online_mask = { .bits = { 1 } };
char derp_arp_tbl[1024] __asm__("arp_tbl");
LX(unsigned long long, iommu_iova_to_phys, (void *domain, unsigned long long iova)) { return iova; }
LX(void *, cavium_ptp_get, (void)) { return NULL; }
LX(void, cavium_ptp_put, (void *ptp)) { }
LX(int, zlib_inflateInit2, (void *strm, int windowBits)) { return -2; }
LX(int, zlib_inflate, (void *strm, int flush)) { return -2; }
LX(int, zlib_inflateEnd, (void *strm)) { return 0; }
LX(int, zlib_inflate_workspacesize, (void)) { return 0; }
