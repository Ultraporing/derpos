// Between the files of lxgpu.
#pragma once
#include <linux/types.h>
#include <asm/pgtable_types.h>
#include "derp.h"

// A call into DerpOS that may give up the processor: `current` is ours again afterwards.
#define LX_ACROSS(result, call)                   \
	do {                                      \
		struct task_struct *me = derp_current_task; \
		int count = __preempt_count;      \
		result = call;                    \
		derp_current_task = me;           \
		__preempt_count = count;          \
	} while (0)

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
// One per driver whose objects can move. `pin` gives 0 for a mapping that is not its driver's or never moves, 1 once
// it holds the object (it leaves in `cookie` and `account` what `unpin` needs), or a negative error.
struct lx_pinner {
	const char *driver; // the DRM driver's name
	int (*pin)(struct file *file, struct vm_area_struct *vma, void **cookie, unsigned long *account);
	void (*unpin)(struct vm_area_struct *vma, void *cookie, unsigned long account);
	int (*hold)(struct drm_gem_object *object, bool hold); // for DerpOS's picture; NULL: its vmap holds it
	struct lx_pinner *next;
};
void lx_add_pinner(struct lx_pinner *pinner);
int lx_buffer_hold(struct drm_gem_object *object, bool hold);
// Pins of programs in the video memory the CPU reaches: all but an eighth, which stays for what the display pins to
// show pictures. Follows the card: 256 MiB without a resizable BAR, all of its memory with one.
static inline bool lx_pins_fit(u64 pinned, u64 mappable)
{
	return pinned <= mappable - mappable / 8;
}
// a pin's `account` when its bytes were counted as card memory (no account of `dk_charge` has this value)
#define LX_CARD_MEMORY (~0UL)
// counts a pin of `size` bytes into `pinned` if it fits the video memory the CPU reaches (derpi915.c, derpxe.c)
static inline bool lx_pin_visible(atomic64_t *pinned, u64 size, u64 mappable)
{
	if (lx_pins_fit(atomic64_add_return(size, pinned), mappable))
		return true;
	atomic64_sub(size, pinned);
	return false;
}
struct device;
void lx_bus_tell(struct device *dev, unsigned long what); // platform.c
long lx_user_maps_done(void); // usermap.c: 0, or why a mapping the ioctl made is gone
void lx_files_reap(void); // runs the release of the files whose last reference is gone
