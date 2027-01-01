// Linux's IOSF mailbox (Intel's Atom chips: the graphics and the power management unit share it), unchanged.
#include <linux/init.h>
#include <linux/module.h>
#include "intel.h"
#undef module_init
#define module_init(function) \
	int __init lx_iosf_init(void) { return function(); }
#undef module_exit
#define module_exit(function)
#include "arch/x86/platform/intel/iosf_mbi.c"
