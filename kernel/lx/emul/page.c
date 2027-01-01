// Whole pages, as drivers use them: blocks of up to MAX_PAGE_ORDER from DerpOS (lx/pages.rs), with a struct page for
// each frame in the vmemmap, so that the headers' reference counting works.
#include <linux/mm.h>
#include <linux/gfp.h>
#include "derp.h"
#include "lx_shrink.h"

// before any driver code runs: vmemmap_base must not change once struct page pointers exist
bool lx_pages_init(void)
{
	vmemmap_base = dk_vmemmap();
	return true;
}

static struct page *page_at(unsigned long address)
{
	return (struct page *)vmemmap_base + (address >> PAGE_SHIFT);
}

static unsigned long address_of(const struct page *page)
{
	return (unsigned long)(page - (const struct page *)vmemmap_base) << PAGE_SHIFT;
}

struct page *__alloc_pages_noprof(gfp_t flags, unsigned int order, int node, nodemask_t *nodes)
{
	unsigned long address;
	struct page *page;
	unsigned int i;

	unsigned long limit = flags & __GFP_DMA ? 1UL << 24 : flags & __GFP_DMA32 ? 1UL << 32 : ~0UL;

	address = dk_pages(order, sizeof(struct page), limit);
	// full: the drivers' caches give what they can back, then once more (not for one that may not wait)
	if (!address && flags & __GFP_DIRECT_RECLAIM && lx_shrink())
		address = dk_pages(order, sizeof(struct page), limit);
	if (!address)
		return NULL;
	page = page_at(address);
	memset(page, 0, sizeof(struct page) << order);
	for (i = 1; i < 1U << order; i++)
		page[i].compound_head = (unsigned long)page | 1;
	set_page_count(page, 1);
	return page;
}

// frees memory of a packet, which is a page reference or from dk_alloc
void lx_buffer_free(void *address)
{
	unsigned long head = dk_pages_head((unsigned long)address);

	if (!head) {
		dk_free(address);
		return;
	}
	if (page_ref_dec_and_test(page_at(head)))
		dk_pages_free(head);
}

// the last reference is already gone
void __folio_put(struct folio *folio)
{
	unsigned long address = address_of((struct page *)folio);

	// a page of a program that a driver held (pin_user_pages) is no block of dk_pages
	if (dk_pages_head(address))
		dk_pages_free(address);
	else
		dk_user_unpin(address);
}

void __free_pages(struct page *page, unsigned int order)
{
	if (put_page_testzero(page))
		__folio_put((struct folio *)page);
}

void __page_frag_cache_drain(struct page *page, unsigned int count)
{
	if (page_ref_sub_and_test(page, count))
		__folio_put((struct folio *)page);
}
