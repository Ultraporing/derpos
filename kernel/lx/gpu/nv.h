// Between the files of lxnv: what NVIDIA's open modules (#328) import beyond the layer and the DRM modules.
#pragma once
#include <linux/sched.h>
#include <linux/types.h>
#include "derp.h"
#include "gpu.h"
#include "../emul/lx_sched.h"

// A call into DerpOS that may give up the processor: `current` is ours again afterwards.
#define LX_ACROSS(result, call)                   \
	do {                                      \
		struct task_struct *me = derp_current_task; \
		int count = __preempt_count;      \
		result = call;                    \
		derp_current_task = me;           \
		__preempt_count = count;          \
	} while (0)

int lx_nv_memory_init(void);
void lx_nv_screen_init(void);

// character devices a driver added: a file of it, opened (release it with fput)
struct file *lx_chr_open(dev_t dev);
// the text of a /proc entry (path without /proc/); bytes, or -errno
ssize_t lx_proc_read(const char *path, char *buffer, size_t size);
// gem.c: reads or writes a shmem file's pages; -EOPNOTSUPP for any other file
ssize_t lx_shmem_copy(struct file *file, void *data, size_t length, loff_t *at, bool write);
int lx_shmem_resize(struct file *file, loff_t size);
