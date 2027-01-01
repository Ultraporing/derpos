// Between the files of lxgpu.
#pragma once
#include <linux/types.h>
#include <asm/pgtable_types.h>
#include "derp.h"

// A call into DerpOS that may give up the processor: `current` is ours again afterwards.
#define LX_ACROSS(result, call)                   \
	do {                                      \
		struct task_struct *lx_me = derp_current_task; \
		int lx_count = __preempt_count;   \
		result = call;                    \
		derp_current_task = lx_me;        \
		__preempt_count = lx_count;       \
	} while (0)

struct file;
struct file_operations;
struct inode;

bool lx_shmem_release(struct file *file); // frees a shmem file; false: it is none
void lx_dma_buf_release(struct file *file); // what d_release does for a dma-buf file; else nothing

extern const struct file_operations *lx_drm_fops;
struct file *lx_file_new(const struct file_operations *fops, struct inode *inode, int flags);
struct vm_area_struct;
// how DerpOS has to cache what is mapped with these page table bits (lx/derp.h; cachemode2protval in memory.c)
static inline unsigned long lx_caching_of(pgprot_t prot)
{
	if (pgprot_val(prot) & _PAGE_PCD)
		return LX_UNCACHED;
	return pgprot_val(prot) & _PAGE_PWT ? LX_WRITE_COMBINE : LX_WRITE_BACK;
}

struct drm_gem_object;
// mappings.c: one per driver whose objects can move, for DerpOS's own picture (kms.c)
struct lx_holder {
	const char *driver; // the DRM driver's name
	int (*hold)(struct drm_gem_object *object, bool hold);
	struct lx_holder *next;
};
void lx_add_holder(struct lx_holder *holder);
int lx_buffer_hold(struct drm_gem_object *object, bool hold);
void lx_map_protect(void *mapping, pgprot_t prot); // before its first page is asked for
// mm.c: the calling program gets an `mm_struct` of its own, which `current->mm` then is; 0 or -ENOMEM
int lx_mm_adopt(void);
struct mm_struct *lx_mm_new(void);
// private test calls on a DRM file, by this ioctl type (mm_test.c)
#define LX_TEST_IOCTL_TYPE 'D'
void lx_map_test(unsigned int busy, bool around);
extern long (*lx_test_ioctl)(struct file *file, unsigned int command, unsigned long argument);
struct device;
void lx_bus_tell(struct device *dev, unsigned long what); // platform.c
long lx_user_maps_done(void); // usermap.c: 0, or why a mapping the ioctl made is gone
void lx_files_reap(void); // runs the release of the files whose last reference is gone
