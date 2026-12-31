// lxnv.ko's start.
#include <linux/init.h>
#include <linux/module.h>
#include "nv.h"

static int __init lxnv_init(void)
{
	int error = lx_nv_memory_init();

	lx_nv_screen_init();
	return error;
}
module_init(lxnv_init);
MODULE_LICENSE("GPL");
