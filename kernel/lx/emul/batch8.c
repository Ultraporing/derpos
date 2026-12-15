// Batch 8: flow offload, percpu memory, DCB, AF_XDP pools, auxiliary devices, read/write semaphores, bit helpers and
// other parts a network driver asks for on the side. Offloads and buses DerpOS has none of answer "not there".
#include <linux/types.h>
#include <linux/errno.h>
#include <linux/err.h>
#include <linux/string.h>
#include <linux/slab.h>
#include <linux/bitmap.h>
#include <linux/completion.h>
#include <linux/pci.h>
#include <linux/jiffies.h>
#include <linux/delay.h>
#include "derp.h"

unsigned int lx_pci_index(const struct pci_dev *dev);

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- flow offload (tc flower): no rules are ever handed to a driver
LX(void, flow_rule_match_ports, (const void *rule, void *out)) { }
LX(void, flow_rule_match_ipv4_addrs, (const void *rule, void *out)) { }
LX(void, flow_rule_match_ipv6_addrs, (const void *rule, void *out)) { }
LX(void, flow_rule_match_enc_keyid, (const void *rule, void *out)) { }
LX(void, flow_rule_match_enc_ports, (const void *rule, void *out)) { }
LX(void, flow_rule_match_enc_ipv4_addrs, (const void *rule, void *out)) { }
LX(void, flow_rule_match_ip, (const void *rule, void *out)) { }
LX(void, flow_rule_match_tcp, (const void *rule, void *out)) { }
LX(void, flow_rule_match_cvlan, (const void *rule, void *out)) { }
LX(void *, flow_block_cb_lookup, (void *block, void *cb, void *ident)) { return NULL; }
LX(int, flow_indr_dev_register, (void *cb, void *priv)) { return 0; }
LX(void, flow_indr_dev_unregister, (void *cb, void *priv, void *release)) { }

// ---- per processor memory is plain memory on one processor
LX(void *, pcpu_alloc_noprof, (size_t size, size_t align, bool reserved, gfp_t gfp)) { return kzalloc(size, GFP_KERNEL); }
LX(void, free_percpu, (void *ptr)) { kfree(ptr); }
LX(void *, vcalloc_noprof, (size_t n, size_t size)) { return kcalloc(n, size, GFP_KERNEL); }

// ---- data center bridging, AF_XDP zero copy pools, PTP workers, dynamic interrupt moderation
LX(int, dcb_ieee_setapp, (void *dev, void *app)) { return 0; }
LX(int, dcb_ieee_delapp, (void *dev, void *app)) { return 0; }
LX(int, dcb_setapp, (void *dev, void *app)) { return 0; }
LX(int, dcb_getapp, (void *dev, void *app)) { return 0; }
LX(void *, xsk_get_pool_from_qid, (void *dev, u16 queue)) { return NULL; }
LX(bool, xsk_tx_peek_desc, (void *pool, void *desc)) { return false; }
LX(u32, xsk_tx_peek_release_desc_batch, (void *pool, u32 max)) { return 0; }
LX(void, xsk_tx_release, (void *pool)) { }
LX(void, xp_set_rxq_info, (void *pool, void *rxq)) { }
LX(int, xp_dma_map, (void *pool, void *dev, unsigned long attrs, void *pages, u32 nr)) { return -EOPNOTSUPP; }
LX(void, xp_dma_unmap, (void *pool, unsigned long attrs)) { }
LX(void *, xp_alloc, (void *pool)) { return NULL; }
LX(u32, xp_alloc_batch, (void *pool, void *xdp, u32 max)) { return 0; }
LX(void, xp_free, (void *xdp)) { }
LX(u64, xp_raw_get_dma, (void *pool, u64 addr)) { return 0; }
LX(void *, xp_raw_get_data, (void *pool, u64 addr)) { return NULL; }
LX(int, ptp_schedule_worker, (void *clock, unsigned long delay)) { return 0; }
LX(void, ptp_cancel_worker_sync, (void *clock)) { }
LX(bool, __trace_trigger_soft_disabled, (void *file)) { return false; }
LX(void, net_dim, (void *dim, const void *end_sample)) { }

// ---- networking odds and ends
LX(u16, netdev_pick_tx, (void *dev, void *skb, void *sb_dev)) { return 0; }
LX(int, ipv6_skip_exthdr, (const void *skb, int start, u8 *nexthdrp, __be16 *frag_offp)) { return -1; }
LX(void, neigh_destroy, (void *neigh)) { }
LX(int, dev_open, (void *dev, void *extack)) { return 0; }
LX(int, register_netevent_notifier, (void *nb)) { return 0; }
LX(int, unregister_netevent_notifier, (void *nb)) { return 0; }
LX(void, netdev_features_change, (void *dev)) { }
LX(void, dst_release, (void *dst)) { }

// ---- devices and buses
LX(void, device_del, (void *dev)) { }
LX(int, device_create_file, (void *dev, const void *attr)) { return 0; }
LX(void, device_remove_file, (void *dev, const void *attr)) { }
LX(int, auxiliary_device_init, (void *adev)) { return -ENODEV; }
LX(int, __auxiliary_device_add, (void *adev, const char *modname)) { return -ENODEV; }
LX(int, simple_open, (void *inode, void *file)) { return 0; }
LX(void, of_node_put, (void *node)) { }
LX(void *, iommu_get_domain_for_dev, (void *dev)) { return NULL; }
LX(void, pci_release_region, (void *dev, int bar)) { }
LX(int, pcie_flr, (void *dev)) { return -ENOTTY; }
LX(u64, pci_get_dsn, (void *dev)) { return 0; }
LX(int, devlink_info_version_stored_put, (void *req, const char *name, const char *value)) { return 0; }
LX(int, devl_port_register_with_ops, (void *devlink, void *port, unsigned int index, const void *ops)) { return 0; }
LX(void, devl_port_unregister, (void *port)) { }
LX(int, devl_register, (void *devlink)) { return 0; }
LX(void, devl_unregister, (void *devlink)) { }
LX(void, dump_stack, (void)) { }
LX(void, __check_object_size, (const void *ptr, unsigned long n, bool to_user)) { }
LX(bool, validate_usercopy_range, (const void *ptr, unsigned long n)) { return true; }

// ---- PCI
LX(u8, pci_find_capability, (struct pci_dev *dev, int cap))
{
	unsigned int offset = dev->bus ? 0 : 0, guard = 48, at = dk_pci_read(lx_pci_index(dev), 0x34) & 0xFC;

	(void)offset;
	while (at && guard--) {
		u32 header = dk_pci_read(lx_pci_index(dev), at);

		if ((header & 0xFF) == cap)
			return at;
		at = header >> 8 & 0xFC;
	}
	return 0;
}

LX(void **, pcim_iomap_table, (struct pci_dev *dev))
{
	static void *table[PCI_STD_NUM_BARS];

	return table;
}

LX(int, pcim_iomap_regions, (struct pci_dev *dev, int mask, const char *name))
{
	void **table = derp_pcim_iomap_table(dev);

	for (int bar = 0; bar < PCI_STD_NUM_BARS; bar++)
		if (mask & 1 << bar)
			table[bar] = pcim_iomap(dev, bar, 0);
	return 0;
}

// ---- locks that do nothing on one thread, waiting, bit helpers
LX(void, down_read, (void *sem)) { }
LX(void, up_read, (void *sem)) { }
LX(void, down_write, (void *sem)) { }
LX(void, up_write, (void *sem)) { }
LX(void, __init_rwsem, (void *sem, const char *name, void *key)) { }
LX(void, __rwlock_init, (void *lock, const char *name, void *key)) { }
LX(int, _mutex_trylock_nest_lock, (void *lock, void *nest)) { return 1; }
LX(bool, mutex_is_locked, (void *lock)) { return false; }
LX(bool, rtnl_trylock, (void)) { return true; }
LX(void, wait_for_completion, (struct completion *x)) { while (!wait_for_completion_timeout(x, HZ)) ; }
LX(bool, flush_work, (struct work_struct *work)) { return false; }
LX(unsigned long, __usecs_to_jiffies, (const unsigned int u)) { return ((unsigned long long)u * HZ + 999999) / 1000000; }
LX(unsigned long, _find_next_zero_bit, (const unsigned long *addr, unsigned long size, unsigned long offset))
{
	for (; offset < size; offset++)
		if (!(addr[offset / 64] >> (offset % 64) & 1))
			return offset;
	return size;
}

LX(void, __bitmap_set, (unsigned long *map, unsigned int start, int len))
{
	while (len-- > 0) {
		map[start / 64] |= 1UL << (start % 64);
		start++;
	}
}

LX(void, __bitmap_clear, (unsigned long *map, unsigned int start, int len))
{
	while (len-- > 0) {
		map[start / 64] &= ~(1UL << (start % 64));
		start++;
	}
}

LX(char *, strcpy, (char *dest, const char *src)) { return memcpy(dest, src, strlen(src) + 1); }
