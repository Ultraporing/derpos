/* Physical page allocator (bitmap) and a small first-fit heap. */
#include "kernel.h"

#define HEAP_PAGES 16384 /* 64 MiB */
#define LOW_PAGES 256    /* the first MiB is left alone */

static uint8_t *used;    /* 1 bit per page, 1 = used or not RAM; lives in RAM from the map */
static uint64_t max_pages, total_pages, free_pages;

struct block {
    size_t size; /* payload bytes */
    struct block *next;
    int is_free;
    int pad[3]; /* header is 32 bytes: keeps payloads 16-byte aligned */
};
static struct block *heap;

static int is_used(uint64_t p) { return used[p / 8] & (1 << (p % 8)); }
static void set_used(uint64_t p) { used[p / 8] |= (uint8_t)(1 << (p % 8)); }
static void set_free(uint64_t p) { used[p / 8] &= (uint8_t)~(1 << (p % 8)); }

void *page_alloc(size_t count)
{
    uint64_t run = 0;
    if (count == 0 || !used)
        return NULL;
    for (uint64_t p = 0; p < max_pages;) {
        if (!(p % 8) && used[p / 8] == 0xFF) { /* skip full bytes quickly */
            run = 0;
            p += 8;
            continue;
        }
        run = is_used(p) ? 0 : run + 1;
        p++;
        if (run == count) {
            uint64_t first = p - count;
            for (uint64_t i = first; i < p; i++)
                set_used(i);
            free_pages -= count;
            return (void *)(first * PAGE_SIZE);
        }
    }
    return NULL;
}

void page_free(void *addr, size_t count)
{
    uint64_t first = (uint64_t)addr / PAGE_SIZE;
    for (uint64_t p = first; p < first + count && p < max_pages; p++) {
        if (is_used(p)) {
            set_free(p);
            free_pages++;
        }
    }
}

uint64_t memory_total_pages(void) { return total_pages; }
uint64_t memory_free_pages(void) { return free_pages; }

#define FOR_EACH_DESC(d, map, map_size, desc_size)                                  \
    for (UINTN off_ = 0; off_ < (map_size); off_ += (desc_size))                     \
        for (const EFI_MEMORY_DESCRIPTOR *d =                                        \
                 (const EFI_MEMORY_DESCRIPTOR *)((const uint8_t *)(map) + off_); d; d = NULL)

/* Marks the pages of all descriptors of the given type free. */
static void release(const void *map, UINTN map_size, UINTN desc_size, UINT32 type)
{
    FOR_EACH_DESC(d, map, map_size, desc_size) {
        if (d->Type != type)
            continue;
        uint64_t first = d->PhysicalStart / PAGE_SIZE;
        for (uint64_t p = first; p < first + d->NumberOfPages && p < max_pages; p++) {
            if (p < LOW_PAGES || !is_used(p))
                continue;
            set_free(p);
            total_pages++;
            free_pages++;
        }
    }
}

void memory_init(const void *map, UINTN map_size, UINTN desc_size)
{
    /* Size the bitmap for everything that is or will become free RAM. */
    FOR_EACH_DESC(d, map, map_size, desc_size) {
        if (d->Type == EfiConventionalMemory || d->Type == EfiBootServicesCode ||
            d->Type == EfiBootServicesData) {
            uint64_t end = d->PhysicalStart / PAGE_SIZE + d->NumberOfPages;
            if (end > max_pages)
                max_pages = end;
        }
    }
    uint64_t bitmap_pages = (max_pages / 8 + PAGE_SIZE) / PAGE_SIZE;
    FOR_EACH_DESC(d, map, map_size, desc_size) {
        if (!used && d->Type == EfiConventionalMemory && d->PhysicalStart >= LOW_PAGES * PAGE_SIZE &&
            d->NumberOfPages >= bitmap_pages) {
            used = (uint8_t *)d->PhysicalStart;
        }
    }
    if (!used)
        return;
    memset(used, 0xFF, bitmap_pages * PAGE_SIZE);
    release(map, map_size, desc_size, EfiConventionalMemory);
    for (uint64_t p = (uint64_t)used / PAGE_SIZE; p < (uint64_t)used / PAGE_SIZE + bitmap_pages; p++)
        set_used(p);
    total_pages -= bitmap_pages;
    free_pages -= bitmap_pages;

    heap = page_alloc(HEAP_PAGES);
    if (heap) {
        heap->size = HEAP_PAGES * PAGE_SIZE - sizeof(*heap);
        heap->next = NULL;
        heap->is_free = 1;
    }
}

/* Only call once running on an own stack with own page tables: boot
   services memory holds the firmware's stack and page tables. */
void memory_reclaim_boot_services(const void *map, UINTN map_size, UINTN desc_size)
{
    release(map, map_size, desc_size, EfiBootServicesCode);
    release(map, map_size, desc_size, EfiBootServicesData);
}

void *kmalloc(size_t size)
{
    if (size == 0 || size > HEAP_PAGES * PAGE_SIZE)
        return NULL;
    size = (size + 15) & ~(size_t)15;
    for (struct block *b = heap; b; b = b->next) {
        if (!b->is_free || b->size < size)
            continue;
        if (b->size >= size + sizeof(*b) + 16) { /* split */
            struct block *rest = (struct block *)((uint8_t *)(b + 1) + size);
            rest->size = b->size - size - sizeof(*b);
            rest->next = b->next;
            rest->is_free = 1;
            b->size = size;
            b->next = rest;
        }
        b->is_free = 0;
        return b + 1;
    }
    return NULL;
}

void kfree(void *ptr)
{
    if (!ptr)
        return;
    ((struct block *)ptr - 1)->is_free = 1;
    for (struct block *b = heap; b; b = b->next) { /* merge neighbours */
        while (b->is_free && b->next && b->next->is_free) {
            b->size += sizeof(*b) + b->next->size;
            b->next = b->next->next;
        }
    }
}
