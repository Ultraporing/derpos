// Between the files of lxgpu.
#pragma once
#include <linux/types.h>
#include <asm/pgtable_types.h>
#include "derp.h"

struct file;
struct file_operations;
struct inode;

bool lx_shmem_release(struct file *file); // frees a shmem file; false: it is none
void lx_dma_buf_release(struct file *file); // what d_release does for a dma-buf file; else nothing

extern const struct file_operations *lx_drm_fops;
struct file *lx_file_new(const struct file_operations *fops, struct inode *inode, int flags);
// chardev.c: how objects that move are held still while mapped; `pin` gives 0 for one that never moves, 1 once it is
// pinned, or a negative error. `account`: the program charged for what the pin holds in RAM (dk_charge), else 0
struct vm_area_struct;
// how DerpOS has to cache what is mapped with these page table bits (lx/derp.h; cachemode2protval in memory.c)
static inline unsigned long lx_caching_of(pgprot_t prot)
{
	if (pgprot_val(prot) & _PAGE_PCD)
		return LX_UNCACHED;
	return pgprot_val(prot) & _PAGE_PWT ? LX_WRITE_COMBINE : LX_WRITE_BACK;
}

struct drm_gem_object;
void lx_set_pinner(int (*pin)(struct vm_area_struct *vma, unsigned long *account),
		   void (*unpin)(struct vm_area_struct *vma, unsigned long account),
		   int (*hold)(struct drm_gem_object *object, bool hold));
int lx_buffer_hold(struct drm_gem_object *object, bool hold);
// Pins of programs in the video memory the CPU reaches: all but an eighth, which stays for what the display pins to
// show pictures. Follows the card: 256 MiB without a resizable BAR, all of its memory with one.
static inline bool lx_pins_fit(u64 pinned, u64 mappable)
{
	return pinned <= mappable - mappable / 8;
}
void lx_files_reap(void); // runs the release of the files whose last reference is gone
