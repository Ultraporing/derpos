// lxintel.ko's start: what Linux sets up at its own start or in built-in drivers that Intel's drivers sit on.
#include <linux/init.h>
#include <linux/module.h>
#include "intel.h"

static int __init lxintel_init(void)
{
	lx_intel_x86_init();
	lx_intel_stolen_init();
	return lx_iosf_init();
}
module_init(lxintel_init);
MODULE_DESCRIPTION("DerpOS: what Intel's graphics drivers ask of the PC");
MODULE_LICENSE("GPL");
