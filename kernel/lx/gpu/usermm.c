// The memory of the calling program and of files, as the GPU drivers reach them: pinned pages, mappings the drivers
// ask for themselves, and small helpers of the memory management.
#include <linux/fs.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/mount.h>
#include <linux/pagemap.h>
#include <linux/slab.h>
#include <linux/writeback.h>
#include "derp.h"
#include "gpu.h"
#include "../emul/lx_sched.h"

// ---- pages of the calling program. DerpOS keeps a held frame until the last reference to its `struct page` is gone
// (__folio_put), also if the program unmaps it meanwhile.
long pin_user_pages(unsigned long start, unsigned long count, unsigned int flags, struct page **pages)
{
	unsigned long i;

	if (start & ~PAGE_MASK || !count)
		return -EINVAL;
	for (i = 0; i < count; i++) {
		unsigned long frame;
		struct page *page;

		LX_ACROSS(frame, dk_user_pin(start + (i << PAGE_SHIFT), !!(flags & FOLL_WRITE), sizeof(*page)));
		if (!frame)
			break;
		page = pfn_to_page(frame >> PAGE_SHIFT);
		if (!page_count(page)) {
			memset(page, 0, sizeof(*page));
			set_page_count(page, 1);
		} else {
			// held already: one hold in DerpOS is enough
			get_page(page);
			dk_user_unpin(frame);
		}
		pages[i] = page;
		cond_resched();
	}
	return i ? i : -EFAULT;
}
EXPORT_SYMBOL(pin_user_pages);

int pin_user_pages_fast(unsigned long start, int count, unsigned int flags, struct page **pages)
{
	return count > 0 ? pin_user_pages(start, count, flags, pages) : -EINVAL;
}
EXPORT_SYMBOL(pin_user_pages_fast);

void unpin_user_pages(struct page **pages, unsigned long count)
{
	unsigned long i;

	for (i = 0; i < count; i++)
		unpin_user_page(pages[i]);
}
EXPORT_SYMBOL(unpin_user_pages);

void unlock_page(struct page *page)
{
	folio_unlock(page_folio(page));
}
EXPORT_SYMBOL(unlock_page);

// A driver that maps a file into the calling program by itself (i915's old mmap ioctl, of chips up to Tiger Lake): the
// drivers cannot change a program's address space. Programs map objects through the card's file instead.
unsigned long vm_mmap(struct file *file, unsigned long address, unsigned long length, unsigned long protection,
		      unsigned long flags, unsigned long offset)
{
	return -ENODEV;
}
EXPORT_SYMBOL(vm_mmap);

// as mm/util.c: a file that describes its mapping instead of making it
int compat_vma_mmap_prepare(struct file *file, struct vm_area_struct *vma)
{
	struct vm_area_desc desc = {
		.mm = vma->vm_mm,
		.file = file,
		.start = vma->vm_start,
		.end = vma->vm_end,
		.pgoff = vma->vm_pgoff,
		.vm_file = vma->vm_file,
		.vm_flags = vma->vm_flags,
		.page_prot = vma->vm_page_prot,
	};
	int error = file->f_op->mmap_prepare(&desc);

	if (error)
		return error;
	vma->vm_pgoff = desc.pgoff;
	if (vma->vm_file != desc.vm_file)
		vma_set_file(vma, desc.vm_file);
	vm_flags_reset(vma, desc.vm_flags);
	vma->vm_page_prot = desc.page_prot;
	vma->vm_ops = desc.vm_ops;
	vma->vm_private_data = desc.private_data;
	return 0;
}
EXPORT_SYMBOL(compat_vma_mmap_prepare);

void *kmemdup_array(const void *from, size_t count, size_t size, gfp_t flags)
{
	size_t length;

	return check_mul_overflow(count, size, &length) ? NULL : kmemdup(from, length, flags);
}
EXPORT_SYMBOL(kmemdup_array);

// the buddy allocator's folio: a block with one reference
struct folio *__folio_alloc_noprof(gfp_t gfp, unsigned int order, int preferred_node, nodemask_t *nodes)
{
	struct page *page = alloc_pages(gfp | __GFP_COMP, order);

	return page ? page_folio(page) : NULL;
}
EXPORT_SYMBOL(__folio_alloc_noprof);

// ---- writing dirty pages back: nothing is written anywhere (no swap, no disk behind these files)
bool folio_redirty_for_writepage(struct writeback_control *wbc, struct folio *folio)
{
	wbc->pages_skipped += folio_nr_pages(folio);
	folio_mark_dirty(folio);
	return true;
}
EXPORT_SYMBOL(folio_redirty_for_writepage);

// no page of a mapping is tagged for writeback, so the walk is at its end at once
struct folio *writeback_iter(struct address_space *mapping, struct writeback_control *wbc, struct folio *folio,
			     int *error)
{
	*error = 0;
	return NULL;
}
EXPORT_SYMBOL(writeback_iter);

// the tmpfs i915 mounts for huge pages is the layer's one mount of files without a name
void kern_unmount(struct vfsmount *mount)
{
}
EXPORT_SYMBOL(kern_unmount);
