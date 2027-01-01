// What NVIDIA's modules ask of the memory management: caching attributes, the pages of the calling program, and the
// descriptions of the RAM that `pfn_valid` and `NODE_DATA` read.
#include <linux/mm.h>
#include <linux/mmzone.h>
#include <linux/module.h>
#include <linux/nodemask.h>
#include <linux/pagemap.h>
#include <linux/set_memory.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <linux/vmstat.h>
#include <asm/set_memory.h>
#include "nv.h"

// ---- caching
static int set_range(unsigned long address, int pages, unsigned int mode)
{
	int i;

	if (address & ~PAGE_MASK || pages < 0)
		return -EINVAL;
	for (i = 0; i < pages; i++) {
		struct page *page = vmalloc_to_page((void *)(address + ((unsigned long)i << PAGE_SHIFT)));

		if (dk_set_caching(page_to_phys(page), PAGE_SIZE, mode))
			return -ENOMEM;
	}
	return 0;
}

int set_memory_uc(unsigned long address, int pages)
{
	return set_range(address, pages, LX_UNCACHED);
}
EXPORT_SYMBOL(set_memory_uc);

int set_memory_wb(unsigned long address, int pages)
{
	return set_range(address, pages, LX_WRITE_BACK);
}
EXPORT_SYMBOL(set_memory_wb);

// no memory encryption: all of it is what a device reads
int set_memory_encrypted(unsigned long address, int pages)
{
	return 0;
}
EXPORT_SYMBOL(set_memory_encrypted);

int set_memory_decrypted(unsigned long address, int pages)
{
	return 0;
}
EXPORT_SYMBOL(set_memory_decrypted);

bool __virt_addr_valid(unsigned long address)
{
	return address >= PAGE_SIZE && address < dk_ram_end();
}
EXPORT_SYMBOL(__virt_addr_valid);

void *__vmalloc_noprof(unsigned long size, gfp_t flags)
{
	return vzalloc_noprof(size);
}
EXPORT_SYMBOL(__vmalloc_noprof);

int set_page_dirty_lock(struct page *page)
{
	int result;

	folio_lock(page_folio(page));
	result = set_page_dirty(page);
	folio_unlock(page_folio(page));
	return result;
}
EXPORT_SYMBOL(set_page_dirty_lock);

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

long get_user_pages_remote(struct mm_struct *mm, unsigned long start, unsigned long count, unsigned int flags,
			   struct page **pages, int *locked)
{
	// another program's memory is out of reach
	return mm == current->mm ? pin_user_pages(start, count, flags, pages) : -EFAULT;
}
EXPORT_SYMBOL(get_user_pages_remote);

void unpin_user_pages_dirty_lock(struct page **pages, unsigned long count, bool dirty)
{
	unsigned long i;

	for (i = 0; i < count; i++) {
		if (dirty)
			set_page_dirty_lock(pages[i]);
		unpin_user_page(pages[i]);
	}
}
EXPORT_SYMBOL(unpin_user_pages_dirty_lock);

// ---- the RAM: one node, and the sections `pfn_valid` looks up
struct mem_section **mem_section;
EXPORT_SYMBOL(mem_section);

struct pglist_data contig_page_data;
EXPORT_SYMBOL(contig_page_data);

nodemask_t node_states[NR_NODE_STATES] = {
	[N_POSSIBLE] = { { 1 } },
	[N_ONLINE] = { { 1 } },
	[N_NORMAL_MEMORY] = { { 1 } },
	[N_MEMORY] = { { 1 } },
	[N_CPU] = { { 1 } },
};
EXPORT_SYMBOL(node_states);

atomic_long_t vm_node_stat[NR_VM_NODE_STAT_ITEMS];
EXPORT_SYMBOL(vm_node_stat);

int __init lx_nv_memory_init(void)
{
	unsigned long frames = dk_ram_end() >> PAGE_SHIFT, pfn;

	contig_page_data.node_present_pages = frames;
	contig_page_data.node_spanned_pages = frames;
	mem_section = kcalloc(NR_SECTION_ROOTS, sizeof(*mem_section), GFP_KERNEL);
	if (!mem_section)
		return -ENOMEM;
	for (pfn = 0; pfn < frames; pfn += PAGES_PER_SECTION) {
		unsigned long number = pfn_to_section_nr(pfn), root = SECTION_NR_TO_ROOT(number);

		if (!mem_section[root])
			mem_section[root] = kcalloc(SECTIONS_PER_ROOT, sizeof(**mem_section), GFP_KERNEL);
		if (!mem_section[root])
			return -ENOMEM;
		mem_section[root][number & SECTION_ROOT_MASK].section_mem_map =
			SECTION_MARKED_PRESENT | SECTION_HAS_MEM_MAP | SECTION_IS_ONLINE | SECTION_IS_EARLY;
	}
	return 0;
}
