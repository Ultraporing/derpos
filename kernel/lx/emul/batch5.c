// Batch 5: the MDIO bus (PHY registers, as phy.c does it), page pools, devlink, seq files, XDP and the rest of the
// parts that network drivers touch on the side. Names carry the Linux symbol; see batch3.c for why.
#include <linux/types.h>
#include <linux/errno.h>
#include <linux/err.h>
#include <linux/string.h>
#include <linux/slab.h>
#include <linux/mm.h>
#include <linux/phy.h>
#include <linux/mii.h>
#include <linux/netdevice.h>
#include <net/page_pool/types.h>
#include <net/page_pool/helpers.h>
#include "derp.h"

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

#include "mdio.h"

// ---- MDIO bus: registered like phy.c's devm variant
int __devm_mdiobus_register(struct device *dev, struct mii_bus *bus, struct module *owner);

LX(struct mii_bus *, mdiobus_alloc_size, (size_t size))
{
	struct mii_bus *bus = kzalloc(sizeof(*bus) + size, GFP_KERNEL);

	if (bus)
		mutex_init(&bus->mdio_lock);
	if (bus && size)
		bus->priv = (void *)(bus + 1);
	return bus;
}

LX(void, mdiobus_free, (struct mii_bus *bus))
{
	lx_mdio_remove(bus);
	kfree(bus);
}
LX(int, __mdiobus_register, (struct mii_bus *bus, struct module *owner)) { return __devm_mdiobus_register(NULL, bus, owner); }
LX(void, mdiobus_unregister, (struct mii_bus *bus))
{
	lx_mdio_remove(bus);
	bus->state = MDIOBUS_UNREGISTERED;
}
LX(struct phy_device *, phy_find_first, (struct mii_bus *bus))
{
	int addr;

	for (addr = 0; addr < PHY_MAX_ADDR; addr++)
		if (bus->mdio_map[addr])
			return mdiobus_get_phy(bus, addr);
	return NULL;
}
LX(int, mdio_mii_ioctl, (const struct mdio_if_info *mdio, struct mii_ioctl_data *mii, int cmd)) { return -EOPNOTSUPP; }
LX(int, phy_do_ioctl, (struct net_device *dev, struct ifreq *ifr, int cmd)) { return -EOPNOTSUPP; }

// ---- page pools: a page of its own per buffer, mapped for DMA if the driver asks
LX(struct page_pool *, page_pool_create, (const struct page_pool_params *params))
{
	struct page_pool *pool = kzalloc(sizeof(*pool), GFP_KERNEL);

	if (!pool)
		return ERR_PTR(-ENOMEM);
	pool->p = params->fast;
	pool->slow = params->slow;
	return pool;
}

LX(void, page_pool_destroy, (struct page_pool *pool)) { kfree(pool); }

LX(netmem_ref, page_pool_alloc_netmems, (struct page_pool *pool, gfp_t gfp))
{
	struct page *page = __alloc_pages_noprof(gfp, pool->p.order, NUMA_NO_NODE, NULL);

	if (!page)
		return 0;
	page->pp = pool;
	if (pool->slow.flags & PP_FLAG_DMA_MAP) {
		dma_addr_t address = dma_map_page_attrs(pool->p.dev, page, 0, PAGE_SIZE << pool->p.order,
							pool->p.dma_dir, 0);

		if (address == DMA_MAPPING_ERROR) {
			__free_pages(page, pool->p.order);
			return 0;
		}
		page->dma_addr = address;
	}
	return page_to_netmem(page);
}

LX(struct page *, page_pool_alloc_pages, (struct page_pool *pool, gfp_t gfp))
{
	return netmem_to_page(page_pool_alloc_netmems(pool, gfp));
}

static void pool_release(struct page_pool *pool, struct page *page)
{
	if (pool->slow.flags & PP_FLAG_DMA_MAP)
		dma_unmap_page_attrs(pool->p.dev, page_pool_get_dma_addr(page), PAGE_SIZE << pool->p.order,
				     pool->p.dma_dir, 0);
	__free_pages(page, pool->p.order);
}

LX(void, page_pool_put_unrefed_netmem, (struct page_pool *pool, netmem_ref netmem, unsigned int sync, bool direct))
{
	pool_release(pool, netmem_to_page(netmem));
}

LX(void, page_pool_put_netmem_bulk, (netmem_ref *data, u32 count))
{
	u32 i;

	for (i = 0; i < count; i++) {
		struct page *page = netmem_to_page(data[i]);

		pool_release(page->pp, page);
	}
}

// ---- devlink, XDP, BPF, tunnel offload and the like: not there; a driver goes on without
LX(void *, priv_to_devlink, (void *priv)) { return NULL; }
LX(void, devl_lock, (void *devlink)) { }
LX(void, devl_unlock, (void *devlink)) { }
LX(int, devlink_info_version_running_put, (void *req, const char *name, const char *value)) { return 0; }
LX(int, devlink_info_version_fixed_put, (void *req, const char *name, const char *value)) { return 0; }
LX(int, devlink_info_serial_number_put, (void *req, const char *sn)) { return 0; }
LX(void, devlink_port_attrs_set, (void *port, const void *attrs)) { }
LX(void, bpf_prog_put, (void *prog)) { }
LX(unsigned int, bpf_dispatcher_xdp_func, (const void *ctx, const void *insn, unsigned int (*bpf_func)(const void *, const void *))) { return 0; }
LX(void, xsk_tx_completed, (void *pool, u32 nb)) { }
LX(bool, xsk_uses_need_wakeup, (void *pool)) { return false; }
LX(void, xsk_set_rx_need_wakeup, (void *pool)) { }
LX(void, xsk_set_tx_need_wakeup, (void *pool)) { }
LX(void, xsk_clear_rx_need_wakeup, (void *pool)) { }
const void *derp_udp_tunnel_nic_ops __asm__("udp_tunnel_nic_ops");
const void *derp_udp_tunnel_nic_ops;

// ---- seq files (debugfs), text scanning
LX(void, seq_putc, (void *m, char c)) { }
LX(void, seq_write, (void *m, const void *data, size_t len)) { }
LX(int, sscanf, (const char *buf, const char *fmt, ...)) { return 0; }
LX(void *, ioremap_wc, (unsigned long long phys, unsigned long size))
{
	// without memory for page tables the mapping stays as it was: uncached, which only is slower
	dk_set_caching(phys, size, LX_WRITE_COMBINE);
	return (void *)phys;
}

// ---- memory with a node: there is one node
LX(void *, __kmalloc_node_noprof, (size_t size, gfp_t flags, int node)) { return __kmalloc_noprof(size, flags); }

// ---- XDP frames: nothing sends them here
LX(void, xdp_return_frame_bulk, (void *frame, void *bulk)) { }
LX(void, xdp_return_frame_rx_napi, (void *frame)) { }
LX(int, xdp_rxq_info_reg, (void *rxq, void *dev, u32 queue, unsigned int napi_id)) { return 0; }
