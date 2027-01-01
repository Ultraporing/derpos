// Linux's MIPI DSI bus (panels of phones and tablets; i915 and xe drive such panels), unchanged. Its initcall, which
// registers the bus, is run by this module's init (init.c).
#include <linux/init.h>
#include <linux/module.h>
#undef postcore_initcall
#define postcore_initcall(function) \
	int __init lx_mipi_dsi_init(void) { return function(); }
#include "drivers/gpu/drm/drm_mipi_dsi.c"
