// lxgpu.ko's start: the initcalls of Linux's files compiled into it, and what the layer sets up itself.
#include <linux/init.h>
#include <linux/module.h>

int lx_dma_buf_init(void);
int lx_buddy_init(void);
int lx_memory_init(void);
int lx_mipi_dsi_init(void);

static int __init lxgpu_init(void)
{
	int error = lx_memory_init();

	if (!error)
		error = lx_dma_buf_init();
	if (!error)
		error = lx_buddy_init();
	return error ? error : lx_mipi_dsi_init();
}
module_init(lxgpu_init);
