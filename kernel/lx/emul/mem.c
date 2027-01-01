// Memory: kmalloc and friends, DMA. All of it comes from DerpOS's heap, where physical address = pointer.
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <linux/dma-mapping.h>
#include <linux/skbuff.h>
#include <linux/log2.h>
#include "derp.h"

// what the headers' inline address arithmetic reads: kernel pointer = physical address
unsigned long page_offset_base;
unsigned long phys_base;
unsigned long vmemmap_base; // struct page pointers are numbers here, never memory
kmem_buckets kmalloc_caches[NR_KMALLOC_TYPES];

static void *allocate(size_t size)
{
	// kmalloc aligns power of two sizes to their size
	unsigned long align = is_power_of_2(size) && size <= PAGE_SIZE ? max_t(size_t, size, 16) : 64;

	return dk_alloc(size, align);
}

// Object caches: each object is a plain allocation of its size and alignment.
struct kmem_cache {
	unsigned int size, align;
	void (*ctor)(void *);
};

struct kmem_cache *__kmem_cache_create_args(const char *name, unsigned int size, struct kmem_cache_args *args,
					    slab_flags_t flags)
{
	struct kmem_cache *cache = dk_alloc(sizeof(*cache), 16);
	unsigned int align = args && args->align ? args->align : 16;

	if (!cache)
		return NULL;
	cache->size = size;
	cache->align = flags & SLAB_HWCACHE_ALIGN ? max(align, 64U) : align;
	cache->ctor = args ? args->ctor : NULL;
	return cache;
}

void *kmem_cache_alloc_noprof(struct kmem_cache *cache, gfp_t flags)
{
	void *object = dk_alloc(cache->size, cache->align);

	if (object && cache->ctor)
		cache->ctor(object);
	return object;
}

void *kmem_cache_alloc_lru_noprof(struct kmem_cache *cache, struct list_lru *lru, gfp_t flags)
{
	return kmem_cache_alloc_noprof(cache, flags);
}

void kmem_cache_free(struct kmem_cache *cache, void *object)
{
	dk_free(object);
}

void kmem_cache_free_bulk(struct kmem_cache *cache, size_t count, void **objects)
{
	while (count--)
		dk_free(objects[count]);
}

unsigned int kmem_cache_size(struct kmem_cache *cache)
{
	return cache->size;
}

// Sheaves: objects set aside beforehand, which the maple tree takes while it may not wait for memory.
struct slab_sheaf {
	unsigned int size, capacity;
	void *objects[];
};

// fills `sheaf` up to `size` objects; -ENOMEM leaves what it has
static int fill(struct kmem_cache *cache, struct slab_sheaf *sheaf, unsigned int size, gfp_t flags)
{
	while (sheaf->size < size) {
		void *object = kmem_cache_alloc_noprof(cache, flags);

		if (!object)
			return -ENOMEM;
		sheaf->objects[sheaf->size++] = object;
	}
	return 0;
}

struct slab_sheaf *kmem_cache_prefill_sheaf(struct kmem_cache *cache, gfp_t flags, unsigned int size)
{
	struct slab_sheaf *sheaf = dk_alloc(struct_size(sheaf, objects, size), 16);

	if (!sheaf)
		return NULL;
	sheaf->size = 0;
	sheaf->capacity = size;
	if (fill(cache, sheaf, size, flags)) {
		kmem_cache_return_sheaf(cache, flags, sheaf);
		return NULL;
	}
	return sheaf;
}

int kmem_cache_refill_sheaf(struct kmem_cache *cache, gfp_t flags, struct slab_sheaf **sheafp, unsigned int size)
{
	struct slab_sheaf *sheaf = *sheafp, *larger;

	if (size <= sheaf->capacity)
		return fill(cache, sheaf, size, flags);
	larger = kmem_cache_prefill_sheaf(cache, flags, size);
	if (!larger)
		return -ENOMEM;
	kmem_cache_return_sheaf(cache, flags, sheaf);
	*sheafp = larger;
	return 0;
}

void kmem_cache_return_sheaf(struct kmem_cache *cache, gfp_t flags, struct slab_sheaf *sheaf)
{
	kmem_cache_free_bulk(cache, sheaf->size, sheaf->objects);
	dk_free(sheaf);
}

void *kmem_cache_alloc_from_sheaf_noprof(struct kmem_cache *cache, gfp_t flags, struct slab_sheaf *sheaf)
{
	return sheaf->size ? sheaf->objects[--sheaf->size] : NULL;
}

unsigned int kmem_cache_sheaf_size(struct slab_sheaf *sheaf)
{
	return sheaf->size;
}

// objects still in use keep their memory
void kmem_cache_destroy(struct kmem_cache *cache)
{
	dk_free(cache);
}

void *__kmalloc_noprof(size_t size, gfp_t flags)
{
	return allocate(size);
}

void *__kmalloc_cache_noprof(struct kmem_cache *cache, gfp_t flags, size_t size)
{
	return allocate(size);
}

void kfree(const void *memory)
{
	dk_free((void *)memory);
}

void *vzalloc_noprof(unsigned long size)
{
	return dk_alloc(size, PAGE_SIZE);
}

void vfree(const void *memory)
{
	dk_free((void *)memory);
}

bool is_vmalloc_addr(const void *address)
{
	return false;
}

void *__netdev_alloc_frag_align(unsigned int size, unsigned int align_mask)
{
	return dk_alloc(size, SMP_CACHE_BYTES);
}

void page_frag_free(void *memory)
{
	lx_buffer_free(memory);
}

void *dma_alloc_attrs(struct device *dev, size_t size, dma_addr_t *handle, gfp_t flags, unsigned long attrs)
{
	// naturally aligned as Linux gives it, up to the heap's limit of 64 KiB
	unsigned long align = PAGE_SIZE << min(get_order(size), 4);
	void *memory = dk_alloc_dma(size, align, dev->coherent_dma_mask);

	if (!memory) {
		pr_err("derp: no DMA memory the device can reach\n");
		return NULL;
	}
	*handle = (dma_addr_t)memory;
	return memory;
}

void dma_free_attrs(struct device *dev, size_t size, void *memory, dma_addr_t handle, unsigned long attrs)
{
	dk_free(memory);
}

// A buffer above what the device can address is refused; there is no bounce buffer.
dma_addr_t dma_map_page_attrs(struct device *dev, struct page *page, size_t offset, size_t size,
			      enum dma_data_direction direction, unsigned long attrs)
{
	dma_addr_t address = ((dma_addr_t)(page - (struct page *)vmemmap_base) << PAGE_SHIFT) + offset;

	if (dev->dma_mask && address + size - 1 > *dev->dma_mask)
		return DMA_MAPPING_ERROR;
	return address;
}

void dma_unmap_page_attrs(struct device *dev, dma_addr_t address, size_t size, enum dma_data_direction direction,
			  unsigned long attrs)
{
}

// memory is coherent on x86
void __dma_sync_single_for_cpu(struct device *dev, dma_addr_t address, size_t size, enum dma_data_direction direction)
{
}

void __dma_sync_single_for_device(struct device *dev, dma_addr_t address, size_t size,
				  enum dma_data_direction direction)
{
}

int dma_set_mask(struct device *dev, u64 mask)
{
	*dev->dma_mask = mask;
	return 0;
}

int dma_set_coherent_mask(struct device *dev, u64 mask)
{
	dev->coherent_dma_mask = mask;
	return 0;
}
