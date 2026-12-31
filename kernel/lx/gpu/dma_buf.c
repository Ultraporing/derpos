// Linux's own drivers/dma-buf/dma-buf.c, unchanged.
// Its initcall is run by this module's init (init.c); a module that stays needs no exit.
#include <linux/init.h>
#include <linux/module.h>
#undef __exitcall
#define __exitcall(function)
#undef subsys_initcall
#define subsys_initcall(function) \
	int __init lx_dma_buf_init(void) { return function(); }
#include "drivers/dma-buf/dma-buf.c"
#include "gpu.h"

// the dentry's d_release, which frees the buffer: there is no dentry cache here
void lx_dma_buf_release(struct file *file)
{
	if (file->f_op != &dma_buf_fops)
		return;
	dma_buf_release(file->f_path.dentry);
}
