// Batch 9: hash tables and ID maps of Linux itself (lib/rhashtable.c, lib/xarray.c), compiled in unchanged.
#include <linux/module.h>
#include <linux/slab.h>
#include <linux/rhashtable.h>
#include <linux/xarray.h>
#include <linux/radix-tree.h>
#include "derp.h"

#include "lib/rhashtable.c"

// no reader can be inside an RCU section when the one thread runs this: the callback may run at once
void derp_call_rcu(struct rcu_head *head, rcu_callback_t func) __asm__("call_rcu");
void derp_call_rcu(struct rcu_head *head, rcu_callback_t func)
{
	func(head);
}

u32 derp_get_random_u32(void) __asm__("get_random_u32");
u32 derp_get_random_u32(void)
{
	u32 value;

	get_random_bytes(&value, sizeof(value));
	return value;
}

// the tree nodes of lib/radix-tree.c, which is not compiled in: plain allocations
struct kmem_cache *radix_tree_node_cachep;

void radix_tree_node_rcu_free(struct rcu_head *head)
{
	kfree(container_of(head, struct radix_tree_node, rcu_head));
}

void *derp_kmem_cache_alloc_lru_noprof(struct kmem_cache *cache, struct list_lru *lru, gfp_t gfp) __asm__("kmem_cache_alloc_lru_noprof");
void *derp_kmem_cache_alloc_lru_noprof(struct kmem_cache *cache, struct list_lru *lru, gfp_t gfp)
{
	return kzalloc(sizeof(struct radix_tree_node), gfp);
}

#include "lib/xarray.c"
