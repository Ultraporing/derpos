// Whole pages, as network drivers use them for received packets: an arena with a struct page for each of its pages,
// so that the headers' reference counting works.
#include <linux/mm.h>
#include <linux/gfp.h>
#include "derp.h"

#define PAGES 4096 // 16 MiB

static unsigned char *arena;
static struct page *pages;
static unsigned char order_of[PAGES]; // order + 1 at the first page of a block, 0 elsewhere
static bool used[PAGES];

// before any driver code runs: vmemmap_base must not change once struct page pointers exist
bool lx_pages_init(void)
{
	if (arena)
		return true;
	pages = dk_alloc(PAGES * sizeof(struct page), 64);
	arena = dk_alloc(PAGES * PAGE_SIZE, PAGE_SIZE);
	if (!pages || !arena)
		return false;
	vmemmap_base = (unsigned long)(pages - ((unsigned long)arena >> PAGE_SHIFT));
	return true;
}

static void release(unsigned int first)
{
	unsigned int i, count = 1U << (order_of[first] - 1);

	for (i = first; i < first + count; i++)
		used[i] = false;
	order_of[first] = 0;
}

struct page *__alloc_pages_noprof(gfp_t flags, unsigned int order, int node, nodemask_t *nodes)
{
	unsigned int count, first, i;

	if (!arena || order > 6)
		return NULL;
	count = 1U << order;
	for (first = 0; first + count <= PAGES; first += count) {
		for (i = 0; i < count && !used[first + i]; i++)
			;
		if (i < count)
			continue;
		for (i = 0; i < count; i++) {
			used[first + i] = true;
			memset(&pages[first + i], 0, sizeof(struct page));
			if (i)
				pages[first + i].compound_head = (unsigned long)&pages[first] | 1;
		}
		order_of[first] = order + 1;
		set_page_count(&pages[first], 1);
		memset(arena + first * PAGE_SIZE, 0, count * PAGE_SIZE);
		return &pages[first];
	}
	return NULL;
}

// the arena page `address` is in, -1 if it is elsewhere
static int index_of(const void *address)
{
	unsigned long offset = (const unsigned char *)address - arena;

	return arena && offset < PAGES * PAGE_SIZE ? (int)(offset >> PAGE_SHIFT) : -1;
}

// frees memory of a packet, which is a page reference or from dk_alloc
void lx_buffer_free(void *address)
{
	int i = index_of(address);

	if (i < 0) {
		dk_free(address);
		return;
	}
	while (i > 0 && !order_of[i])
		i--;
	if (order_of[i] && page_ref_dec_and_test(&pages[i]))
		release(i);
}

// the last reference is already gone
void __folio_put(struct folio *folio)
{
	long i = (struct page *)folio - pages;

	if (i >= 0 && i < PAGES && order_of[i])
		release(i);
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
