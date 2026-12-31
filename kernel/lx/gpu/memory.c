// What the GPU memory manager (TTM) and amdgpu ask of memory: caching attributes of pages and device memory, the page
// helpers of the memory management, and what Linux says about the RAM.
#include <linux/io.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/pagemap.h>
#include <linux/shmem_fs.h>
#include <linux/swap.h>
#include <linux/wait_bit.h>
#include <asm/io.h>
#include <asm/pgtable.h>
#include <asm/set_memory.h>
#include "derp.h"

// ---- caching. Page table bits as this layer encodes them (lx/derp.h LX_WRITE_COMBINE, LX_UNCACHED); DerpOS has its
// own layout and translates.
pteval_t __default_kernel_pte_mask = ~0;

unsigned long cachemode2protval(enum page_cache_mode mode)
{
	switch (mode) {
	case _PAGE_CACHE_MODE_WC:
		return _PAGE_PWT;
	case _PAGE_CACHE_MODE_UC_MINUS:
	case _PAGE_CACHE_MODE_UC:
		return _PAGE_PCD | _PAGE_PWT;
	default:
		return 0;
	}
}

pgprot_t pgprot_writecombine(pgprot_t prot)
{
	return __pgprot((pgprot_val(prot) & ~_PAGE_CACHE_MASK) | cachemode2protval(_PAGE_CACHE_MODE_WC));
}

pgprot_t vm_get_page_prot(vm_flags_t flags)
{
	return __pgprot(0);
}

static int set_cache(struct page **pages, int count, unsigned int mode)
{
	int i, error = 0;

	for (i = 0; i < count && !error; i++)
		error = dk_set_caching(page_to_phys(pages[i]), PAGE_SIZE, mode) ? -ENOMEM : 0;
	return error;
}

int set_pages_array_wb(struct page **pages, int count)
{
	return set_cache(pages, count, LX_WRITE_BACK);
}

int set_pages_array_wc(struct page **pages, int count)
{
	return set_cache(pages, count, LX_WRITE_COMBINE);
}

int set_pages_array_uc(struct page **pages, int count)
{
	return set_cache(pages, count, LX_UNCACHED);
}

int set_pages_wb(struct page *page, int count)
{
	return dk_set_caching(page_to_phys(page), (unsigned long)count << PAGE_SHIFT, LX_WRITE_BACK) ? -ENOMEM : 0;
}

// device memory and memory the firmware kept back, mapped as asked (the address is the physical one)
static void __iomem *map_as(resource_size_t at, unsigned long size, unsigned int mode)
{
	if (!size || dk_set_caching(at, size, mode))
		return NULL;
	return (void __iomem *)at;
}

void __iomem *ioremap_cache(resource_size_t at, unsigned long size)
{
	return map_as(at, size, LX_WRITE_BACK);
}

void *memremap(resource_size_t at, size_t size, unsigned long flags)
{
	unsigned int mode = flags & MEMREMAP_WB ? LX_WRITE_BACK : flags & MEMREMAP_WC ? LX_WRITE_COMBINE : LX_UNCACHED;

	return (void __force *)map_as(at, size, mode);
}

void memunmap(void *address)
{
}

void memset_io(volatile void __iomem *to, int value, size_t length)
{
	volatile u8 __iomem *at = to;

	while (length && (unsigned long)at & 3) {
		writeb(value, at++);
		length--;
	}
	for (; length >= 4; at += 4, length -= 4)
		writel((u8)value * 0x01010101U, at);
	while (length--)
		writeb(value, at++);
}

// ---- pages. clear_page's variants are called from inline assembly with the page in rdi and only rax and rcx given up.
asm(".text\n"
    ".globl clear_page_orig\n.globl clear_page_rep\n.globl clear_page_erms\n"
    "clear_page_orig:\nclear_page_rep:\nclear_page_erms:\n"
    "	xorl %eax, %eax\n"
    "	movl $512, %ecx\n"
    "	rep stosq\n"
    "	ret\n");
EXPORT_SYMBOL(clear_page_orig);

void copy_page(void *to, void *from)
{
	memcpy(to, from, PAGE_SIZE);
}

// the block's pages become pages of their own, each freed by itself
void split_page(struct page *page, unsigned int order)
{
	unsigned int i;

	if (dk_pages_split(page_to_phys(page)))
		return;
	for (i = 1; i < 1U << order; i++) {
		page[i].compound_head = 0;
		set_page_count(page + i, 1);
	}
}

void __folio_lock(struct folio *folio)
{
	wait_on_bit_lock(folio_flags(folio, 0), PG_locked, TASK_UNINTERRUPTIBLE);
}

void folio_unlock(struct folio *folio)
{
	clear_bit_unlock(PG_locked, folio_flags(folio, 0));
	smp_mb__after_atomic();
	wake_up_bit(folio_flags(folio, 0), PG_locked);
}

// nothing reclaims, so an access is not counted
void mark_page_accessed(struct page *page)
{
}

bool set_page_dirty(struct page *page)
{
	return !test_and_set_bit(PG_dirty, &page->flags.f);
}

bool folio_clear_dirty_for_io(struct folio *folio)
{
	return test_and_clear_bit(PG_dirty, folio_flags(folio, 0));
}

struct page *shmem_read_mapping_page_gfp(struct address_space *mapping, pgoff_t index, gfp_t gfp)
{
	struct folio *folio = shmem_read_folio_gfp(mapping, index, gfp);

	return IS_ERR(folio) ? ERR_CAST(folio) : folio_page(folio, 0);
}

// there is no swap: the folio stays in memory and locked, as Linux says when it cannot write one out
int shmem_writeout(struct folio *folio, struct swap_iocb **plug, struct list_head *list)
{
	return AOP_WRITEPAGE_ACTIVATE;
}

// freed memory is not cleared (init_on_free is off)
DEFINE_STATIC_KEY_FALSE(init_on_free);

// ---- the RAM
atomic_long_t _totalram_pages;

void si_meminfo(struct sysinfo *info)
{
	unsigned long total, free;

	dk_meminfo(&total, &free);
	memset(info, 0, sizeof(*info));
	info->totalram = total >> PAGE_SHIFT;
	info->freeram = free >> PAGE_SHIFT;
	info->mem_unit = PAGE_SIZE;
}

int page_is_ram(unsigned long pfn)
{
	return pfn < dk_ram_end() >> PAGE_SHIFT;
}

int __init lx_memory_init(void)
{
	unsigned long total, free;

	dk_meminfo(&total, &free);
	atomic_long_set(&_totalram_pages, total >> PAGE_SHIFT);
	return 0;
}
