// Batch 9: hash tables and ID maps of Linux itself (lib/rhashtable.c, lib/xarray.c), compiled in unchanged.
#include <linux/module.h>
#include <linux/slab.h>
#include <linux/rhashtable.h>
#include <linux/xarray.h>
#include <linux/radix-tree.h>
#include "derp.h"

#include "lib/rhashtable.c"

u32 derp_get_random_u32(void) __asm__("get_random_u32");
u32 derp_get_random_u32(void)
{
	u32 value;

	get_random_bytes(&value, sizeof(value));
	return value;
}

#include "lib/xarray.c"
