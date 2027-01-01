// A program's mappings of driver files, as the drivers know them: a VMA each. DerpOS maps none of their pages up front
// (process/revoke.rs): the program's first access asks the driver's fault handler for the page, what the handler
// inserts goes into every program that has the mapping, and `unmap_mapping_range` takes pages back out, so that a
// driver can move or drop what is mapped.
#include <linux/delay.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/list.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <drm/drm_device.h>
#include <drm/drm_drv.h>
#include <drm/drm_gem.h>
#include "derp.h"
#include "gpu.h"

// where a mapping lies is DerpOS's matter: the drivers see this address
#define MAP_BASE (1UL << 32)

struct lx_map {
	struct vm_area_struct vma;
	struct list_head all;
	unsigned long pages;
	unsigned long *frames; // what the driver has put where; 0: to be faulted
};

static LIST_HEAD(maps);

// for the selftest (gpu/mm_test.c): so many faults find the driver busy; a fault brings the whole mapping, as TTM's
// brings the pages around
static unsigned int test_busy;
static bool test_around;

void lx_map_test(unsigned int busy, bool around)
{
	test_busy = busy;
	test_around = around;
}
EXPORT_SYMBOL(lx_map_test);

static void put_frame(struct lx_map *map, unsigned long index, unsigned long frame)
{
	map->frames[index] = frame;
	dk_view_insert((unsigned long)map, index, frame);
}

// every mapping is a `struct lx_map`, so its page at `address` can be named
vm_fault_t vmf_insert_pfn_prot(struct vm_area_struct *vma, unsigned long address, unsigned long pfn,
			       pgprot_t prot)
{
	struct lx_map *map = container_of(vma, struct lx_map, vma);
	unsigned long index = (address - vma->vm_start) >> PAGE_SHIFT;

	if (address < vma->vm_start || index >= map->pages)
		return VM_FAULT_SIGBUS;
	// the low bits say how DerpOS has to cache the page (LX_WRITE_COMBINE, LX_UNCACHED)
	put_frame(map, index, pfn << PAGE_SHIFT | lx_caching_of(prot));
	return VM_FAULT_NOPAGE;
}

vm_fault_t vmf_insert_pfn(struct vm_area_struct *vma, unsigned long address, unsigned long pfn)
{
	return vmf_insert_pfn_prot(vma, address, pfn, vma->vm_page_prot);
}

// memory of a device mapped at once, as NVIDIA's modules and virtio's "vram" blobs do
int remap_pfn_range(struct vm_area_struct *vma, unsigned long address, unsigned long pfn, unsigned long size,
		    pgprot_t prot)
{
	unsigned long at;

	for (at = 0; at < size; at += PAGE_SIZE)
		if (vmf_insert_pfn_prot(vma, address + at, pfn + (at >> PAGE_SHIFT), prot) != VM_FAULT_NOPAGE)
			return -EINVAL;
	return 0;
}
EXPORT_SYMBOL(remap_pfn_range);

vm_fault_t vmf_insert_mixed(struct vm_area_struct *vma, unsigned long address, unsigned long pfn)
{
	return vmf_insert_pfn(vma, address, pfn);
}
EXPORT_SYMBOL(vmf_insert_mixed);

int vm_insert_page(struct vm_area_struct *vma, unsigned long address, struct page *page)
{
	return vmf_insert_pfn(vma, address, page_to_pfn(page)) == VM_FAULT_NOPAGE ? 0 : -EFAULT;
}
EXPORT_SYMBOL(vm_insert_page);

// DerpOS picks a mapping's address only after the driver set it up, so the drivers do not know where any mapping lies:
// a lookup by address fails rather than name a wrong one
struct vm_area_struct *find_vma_intersection(struct mm_struct *mm, unsigned long start, unsigned long end)
{
	return NULL;
}
EXPORT_SYMBOL(find_vma_intersection);

int follow_pfnmap_start(struct follow_pfnmap_args *args)
{
	struct lx_map *map = container_of(args->vma, struct lx_map, vma);
	unsigned long index = (args->address - args->vma->vm_start) >> PAGE_SHIFT;

	if (args->address < args->vma->vm_start || index >= map->pages || !map->frames[index])
		return -EINVAL;
	args->pfn = map->frames[index] >> PAGE_SHIFT;
	args->pgprot = args->vma->vm_page_prot;
	args->writable = !!(args->vma->vm_flags & VM_WRITE);
	args->special = true;
	return 0;
}
EXPORT_SYMBOL(follow_pfnmap_start);

void follow_pfnmap_end(struct follow_pfnmap_args *args)
{
}
EXPORT_SYMBOL(follow_pfnmap_end);

// ---- a driver that fills a range of a mapping's page table entries itself (i915), while it handles a fault. The
// entries are made in a scratch entry and taken over into the mapping.
static struct faulting {
	struct lx_map *map;
	struct task_struct *task;
	struct faulting *next;
} *faulting;

static struct lx_map *map_at(struct mm_struct *mm, unsigned long address, unsigned long size)
{
	struct faulting *entry;

	for (entry = faulting; entry; entry = entry->next) {
		struct vm_area_struct *vma = &entry->map->vma;

		if (entry->task == current && vma->vm_mm == mm && address >= vma->vm_start && size <= vma->vm_end - address)
			return entry->map;
	}
	return NULL;
}

int apply_to_page_range(struct mm_struct *mm, unsigned long address, unsigned long size, pte_fn_t function,
			void *data)
{
	struct lx_map *map = map_at(mm, address, size);
	unsigned long at;

	if (!map || (address | size) & ~PAGE_MASK)
		return -EINVAL;
	for (at = address; at < address + size; at += PAGE_SIZE) {
		pte_t entry = __pte(0);
		int error = function(&entry, at, data);

		if (error)
			return error;
		if (pte_present(entry))
			put_frame(map, (at - map->vma.vm_start) >> PAGE_SHIFT,
				  (unsigned long)pte_pfn(entry) << PAGE_SHIFT | lx_caching_of(pte_pgprot(entry)));
	}
	return 0;
}
EXPORT_SYMBOL(apply_to_page_range);

// ---- taking pages back. The frames are forgotten first: a later fault asks the driver again.
static void zap(struct lx_map *map, unsigned long first, unsigned long count)
{
	if (first >= map->pages)
		return;
	count = min(count, map->pages - first);
	memset(map->frames + first, 0, count * sizeof(*map->frames));
	dk_view_zap((unsigned long)map, first, count);
}

void zap_vma_ptes(struct vm_area_struct *vma, unsigned long address, unsigned long size)
{
	if (address >= vma->vm_start)
		zap(container_of(vma, struct lx_map, vma), (address - vma->vm_start) >> PAGE_SHIFT, size >> PAGE_SHIFT);
}
EXPORT_SYMBOL(zap_vma_ptes);

// `length` 0: to the end of the file; `even_cows` matters to private mappings only, which drivers are not given
void unmap_mapping_range(struct address_space *mapping, loff_t const start, loff_t const length, int even_cows)
{
	unsigned long first = start >> PAGE_SHIFT;
	unsigned long end = length ? first + (PAGE_ALIGN(length) >> PAGE_SHIFT) : ULONG_MAX;
	struct lx_map *map;

	// `dk_view_zap` does not give the processor away: the list stands still
	list_for_each_entry(map, &maps, all) {
		unsigned long from = map->vma.vm_pgoff, to = from + map->pages;

		if (map->vma.vm_file->f_mapping != mapping || first >= to || end <= from)
			continue;
		zap(map, max(first, from) - from, min(end, to) - max(first, from));
	}
}
EXPORT_SYMBOL(unmap_mapping_range);

static int fault_page(struct lx_map *map, unsigned long i)
{
	struct vm_area_struct *vma = &map->vma;
	struct vm_fault vmf = {
		.vma = vma,
		.address = vma->vm_start + (i << PAGE_SHIFT),
		.pgoff = vma->vm_pgoff + i,
		.flags = FAULT_FLAG_USER,
	};

	if (map->frames[i])
		return 0;
	if (!vma->vm_ops || !vma->vm_ops->fault)
		return -ENODEV;
	{
		struct faulting entry = { .map = map, .task = current, .next = faulting }, **at;
		vm_fault_t result;

		faulting = &entry;
		if (test_busy) {
			test_busy--;
			msleep(1); // long enough for another thread to try to change the memory meanwhile
			result = VM_FAULT_NOPAGE;
		} else {
			result = vma->vm_ops->fault(&vmf);
		}
		for (at = &faulting; *at != &entry; at = &(*at)->next)
			;
		*at = entry.next;
		if (!(result & (VM_FAULT_NOPAGE | VM_FAULT_RETRY)))
			return -EFAULT;
	}
	// nothing put there: the driver could not just now (a lock was taken, a signal came) and wants to be asked again
	return map->frames[i] ? 0 : -EAGAIN;
}

// DerpOS asks for page `index` for a program that does not have it
int lx_map_fault(void *mapping, unsigned long index)
{
	struct lx_map *map = mapping;
	int error;

	if (index >= map->pages)
		return -EFAULT;
	error = fault_page(map, index);
	// one that was there already (prefaulted, or mapped at mmap); a fault handler's own inserts are done
	if (!error)
		dk_view_insert((unsigned long)map, index, map->frames[index]);
	for (index = 0; !error && test_around && index < map->pages; index++)
		if (!fault_page(map, index))
			dk_view_insert((unsigned long)map, index, map->frames[index]);
	return error;
}
EXPORT_SYMBOL(lx_map_fault);

vm_fault_t handle_mm_fault(struct vm_area_struct *vma, unsigned long address, unsigned int flags,
			   struct pt_regs *regs)
{
	struct lx_map *map = container_of(vma, struct lx_map, vma);
	unsigned long index = (address - vma->vm_start) >> PAGE_SHIFT;

	if (address < vma->vm_start || index >= map->pages || (flags & FAULT_FLAG_WRITE && !(vma->vm_flags & VM_WRITE)))
		return VM_FAULT_SIGSEGV;
	switch (fault_page(map, index)) {
	case 0:
		return 0;
	case -EAGAIN:
		return VM_FAULT_NOPAGE; // the caller looks again and faults again
	default:
		return VM_FAULT_SIGBUS;
	}
}
EXPORT_SYMBOL(handle_mm_fault);

// ---- objects that move: DerpOS's own picture (kms.c) is kept in place for as long as it is shown
static struct lx_holder *holders;

void lx_add_holder(struct lx_holder *holder)
{
	holder->next = holders;
	holders = holder;
}
EXPORT_SYMBOL(lx_add_holder);

int lx_buffer_hold(struct drm_gem_object *object, bool hold)
{
	struct lx_holder *holder;

	for (holder = holders; holder; holder = holder->next)
		if (!strcmp(holder->driver, object->dev->driver->name))
			return holder->hold(object, hold);
	return 0;
}
EXPORT_SYMBOL(lx_buffer_hold);

// the selftest looks at what a fault brought
unsigned long lx_map_frame(void *mapping, unsigned long index)
{
	struct lx_map *map = mapping;

	return index < map->pages ? map->frames[index] : 0;
}
EXPORT_SYMBOL(lx_map_frame);

// ---- the life of a mapping
void lx_map_protect(void *mapping, pgprot_t prot)
{
	((struct lx_map *)mapping)->vma.vm_page_prot = prot;
}

void lx_map_close(void *mapping)
{
	struct lx_map *map = mapping;

	list_del(&map->all);
	if (map->vma.vm_ops && map->vma.vm_ops->close)
		map->vma.vm_ops->close(&map->vma);
	fput(map->vma.vm_file);
	mmdrop(map->vma.vm_mm);
	kvfree(map->frames);
	kfree(map);
	lx_files_reap();
}

long lx_file_mmap(struct file *file, unsigned long length, unsigned long pgoff, int writable)
{
	struct lx_map *map;
	vm_flags_t flags = VM_SHARED | VM_MAYSHARE | VM_READ | VM_MAYREAD;
	int error;

	if (!file->f_op->mmap)
		return -ENODEV;
	if (!length || length & ~PAGE_MASK)
		return -EINVAL;
	error = lx_mm_adopt();
	if (error)
		return error;
	map = kzalloc(sizeof(*map), GFP_KERNEL);
	if (!map)
		return -ENOMEM;
	map->pages = length >> PAGE_SHIFT;
	map->frames = kvcalloc(map->pages, sizeof(*map->frames), GFP_KERNEL);
	if (!map->frames) {
		kfree(map);
		return -ENOMEM;
	}
	if (writable)
		flags |= VM_WRITE | VM_MAYWRITE;
	vm_flags_init(&map->vma, flags);
	map->vma.vm_start = MAP_BASE;
	map->vma.vm_end = MAP_BASE + length;
	map->vma.vm_pgoff = pgoff;
	map->vma.vm_file = get_file(file);
	map->vma.vm_mm = current->mm;
	mmgrab(map->vma.vm_mm);
	list_add(&map->all, &maps);
	error = file->f_op->mmap(file, &map->vma); // checks that this client may map the object there
	if (error) {
		map->vma.vm_ops = NULL;
		lx_map_close(map);
		return error;
	}
	return (long)map;
}
EXPORT_SYMBOL(lx_file_mmap);
EXPORT_SYMBOL(lx_map_close);
