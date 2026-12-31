// Linux's buddy allocator of device memory (amdgpu hands out VRAM with it).
// Its initcall is run by this module's init (init.c).
#include <linux/init.h>
#include <linux/module.h>
#undef module_init
#define module_init(function) \
	int __init lx_buddy_init(void) { return function(); }
#undef module_exit
#define module_exit(function)
#include "drivers/gpu/buddy.c"
