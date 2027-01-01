// A driver that maps a file into the calling program by itself, from inside an ioctl (i915's old mmap ioctl, of chips
// up to Tiger Lake). DerpOS maps it at once. What the driver changes about the area afterwards (write combining, found
// through `find_vma`) takes effect when the ioctl ends: the file is mapped anew at the same address.
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/mm.h>
#include <linux/mman.h>
#include <linux/module.h>
#include <linux/slab.h>
#include "derp.h"
#include "gpu.h"
#include "../emul/lx_sched.h"

struct made {
	struct task_struct *task;
	struct vm_area_struct vma;
	struct made *next;
};

static struct made *made; // by the ioctls that are running

// maps `length` bytes of `file` into the program, at `address` (0: anywhere): the address or a negative errno
static long map(struct file *file, unsigned long address, unsigned long length, unsigned long pgoff, int writable,
		unsigned long caching)
{
	long mapping = lx_file_mmap(file, length, pgoff, writable);
	unsigned long *frames, i;
	long result;

	if (IS_ERR_VALUE(mapping))
		return mapping;
	frames = (unsigned long *)lx_map_frames((void *)mapping);
	for (i = 0; i < length >> PAGE_SHIFT; i++)
		frames[i] |= caching;
	LX_ACROSS(result, dk_user_map((void *)mapping, frames, length >> PAGE_SHIFT, address)); // takes the mapping
	return result;
}

unsigned long vm_mmap(struct file *file, unsigned long address, unsigned long length, unsigned long protection,
		      unsigned long flags, unsigned long offset)
{
	struct made *entry;
	loff_t size;
	long result;

	if (!file || address || flags != MAP_SHARED || offset & ~PAGE_MASK)
		return -EINVAL;
	size = i_size_read(file_inode(file));
	if (!length || length > size || offset > size - length)
		return -EINVAL;
	length = PAGE_ALIGN(length);
	entry = kzalloc(sizeof(*entry), GFP_KERNEL);
	if (!entry)
		return -ENOMEM;
	result = map(file, 0, length, offset >> PAGE_SHIFT, !!(protection & PROT_WRITE), 0);
	if (IS_ERR_VALUE(result)) {
		kfree(entry);
		return result;
	}
	entry->task = current;
	vm_flags_init(&entry->vma, VM_SHARED | VM_MAYSHARE | VM_READ | VM_MAYREAD |
					   (protection & PROT_WRITE ? VM_WRITE | VM_MAYWRITE : 0));
	entry->vma.vm_start = result;
	entry->vma.vm_end = result + length;
	entry->vma.vm_pgoff = offset >> PAGE_SHIFT;
	entry->vma.vm_file = get_file(file);
	entry->vma.vm_mm = current->mm;
	entry->vma.vm_page_prot = PAGE_SHARED;
	entry->next = made;
	made = entry;
	return result;
}
EXPORT_SYMBOL(vm_mmap);

// only areas the running ioctl made are known: DerpOS picks every other mapping's address after the driver saw it
struct vm_area_struct *find_vma(struct mm_struct *mm, unsigned long address)
{
	struct made *entry;

	for (entry = made; entry; entry = entry->next)
		if (entry->task == current && address >= entry->vma.vm_start && address < entry->vma.vm_end)
			return &entry->vma;
	return NULL;
}
EXPORT_SYMBOL(find_vma);

// the ioctl is over (chardev.c). A write-combining mapping that could not be made anew fails it: the first one may
// be gone by then.
long lx_user_maps_done(void)
{
	struct made **at = &made, *entry;
	long failed = 0;

	while ((entry = *at)) {
		if (entry->task != current) {
			at = &entry->next;
			continue;
		}
		*at = entry->next;
		if (lx_caching_of(entry->vma.vm_page_prot) == LX_WRITE_COMBINE) {
			long result = map(entry->vma.vm_file, entry->vma.vm_start,
					  entry->vma.vm_end - entry->vma.vm_start, entry->vma.vm_pgoff,
					  !!(entry->vma.vm_flags & VM_WRITE), LX_WRITE_COMBINE);

			if (IS_ERR_VALUE(result))
				failed = result;
		}
		fput(entry->vma.vm_file);
		kfree(entry);
		lx_files_reap();
		at = &made; // `map` gave the processor away
	}
	return failed;
}
