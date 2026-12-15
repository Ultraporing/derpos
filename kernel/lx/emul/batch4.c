// Batch 4: DMA pools, and the 8390 core of Linux (NE2000 and its relatives) compiled in unchanged.
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/io.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/dmapool.h>
#include <linux/slab.h>
#include <linux/delay.h>
#include <linux/interrupt.h>
#include "derp.h"

// ---- DMA pools: every block is a piece of DMA memory of its own
struct dma_pool {
	struct device *dev;
	size_t size;
};

struct dma_pool *dma_pool_create_node(const char *name, struct device *dev, size_t size, size_t align,
				      size_t boundary, int node)
{
	struct dma_pool *pool = kmalloc(sizeof(*pool), GFP_KERNEL);

	if (!pool)
		return NULL;
	pool->dev = dev;
	pool->size = size;
	return pool;
}

void dma_pool_destroy(struct dma_pool *pool)
{
	kfree(pool);
}

void *dma_pool_alloc(struct dma_pool *pool, gfp_t flags, dma_addr_t *handle)
{
	return dma_alloc_attrs(pool->dev, pool->size, handle, flags, 0);
}

void dma_pool_free(struct dma_pool *pool, void *memory, dma_addr_t handle)
{
	dma_free_attrs(pool->dev, pool->size, memory, handle, 0);
}

// ---- the 8390 core: the driver of ne2k-pci and its relatives calls ei_open, ei_interrupt and the rest
#undef module_init
#undef module_exit
#define module_init(fn)
#define module_exit(fn)
#include "drivers/net/ethernet/8390/8390.c"

// ---- alloc_etherdev expands to this in current headers: an Ethernet device is what alloc_etherdev_mqs makes
void ether_setup(struct net_device *dev)
{
	// alloc_etherdev_mqs has set the Ethernet fields up already
}

struct net_device *alloc_netdev_mqs(int sizeof_priv, const char *name, unsigned char name_assign_type,
				    void (*setup)(struct net_device *), unsigned int txqs, unsigned int rxqs)
{
	struct net_device *dev = alloc_etherdev_mqs(sizeof_priv, txqs, rxqs);

	if (!dev)
		return NULL;
	strscpy(dev->name, name, sizeof(dev->name));
	setup(dev);
	return dev;
}
