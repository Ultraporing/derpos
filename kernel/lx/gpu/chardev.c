// What DerpOS calls for a program that uses a driver's file: open of /dev/dri, ioctl, read, poll, seek, mmap. A
// mapping is a VMA as the drivers know it; its pages are all faulted in at once and DerpOS maps the frames.
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/major.h>
#include <linux/mm.h>
#include <linux/poll.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <drm/drm_device.h>
#include <drm/drm_drv.h>
#include <drm/drm_gem.h>
#include <drm/drm_ioctl.h>
#include "derp.h"
#include "gpu.h"

long lx_dri_open(unsigned int minor)
{
	struct inode *inode;
	struct file *file;
	long error;

	if (!lx_drm_fops)
		return -ENODEV;
	inode = alloc_anon_inode(NULL);
	if (IS_ERR(inode))
		return PTR_ERR(inode);
	inode->i_rdev = MKDEV(DRM_MAJOR, minor);
	inode->i_mode = S_IFCHR | 0660;
	// a program's O_NONBLOCK is DerpOS's matter: the driver never waits for events itself
	file = lx_file_new(lx_drm_fops, inode, O_RDWR | O_NONBLOCK);
	if (IS_ERR(file)) {
		iput(inode);
		return PTR_ERR(file);
	}
	error = file->f_op->open(inode, file); // drm_stub_open: replaces f_op with the driver's
	if (error) {
		// nothing was opened: the release must not run
		static const struct file_operations none;

		file->f_op = &none;
		fput(file);
		lx_files_reap();
		return error;
	}
	return (long)file;
}

void lx_file_put(struct file *file)
{
	fput(file);
	lx_files_reap();
}

long lx_file_ioctl(struct file *file, unsigned int command, unsigned long argument)
{
	long result = -ENOTTY;

	get_file(file);
	if (file->f_op->unlocked_ioctl)
		result = file->f_op->unlocked_ioctl(file, command, argument);
	lx_file_put(file);
	return result == -ENOIOCTLCMD ? -ENOTTY : result;
}

long lx_file_read(struct file *file, unsigned long buffer, unsigned long length)
{
	long result;

	if (!file->f_op->read)
		return -EINVAL;
	get_file(file);
	result = file->f_op->read(file, (char __user *)buffer, min(length, (unsigned long)INT_MAX), &file->f_pos);
	lx_file_put(file);
	return result;
}

unsigned int lx_file_poll(struct file *file)
{
	return file->f_op->poll ? (__force unsigned int)file->f_op->poll(file, NULL)
				: (__force unsigned int)DEFAULT_POLLMASK;
}

long lx_file_seek(struct file *file, long offset, int whence)
{
	return file->f_op->llseek ? file->f_op->llseek(file, offset, whence) : -ESPIPE;
}

// ---- mappings
// where a mapping lies is DerpOS's matter: the drivers see this address
#define MAP_BASE (1UL << 32)

struct lx_map {
	struct vm_area_struct vma;
	unsigned long pages;
	unsigned long *frames;
	const struct lx_pinner *pinner; // who holds the object where it is, NULL: nobody
	void *cookie;		       // what the pinner needs to let go of it
	unsigned long account;	       // the program charged for the pin
};

// every mapping is a `struct lx_map`, so its page at `address` can be named
vm_fault_t vmf_insert_pfn_prot(struct vm_area_struct *vma, unsigned long address, unsigned long pfn,
			       pgprot_t prot)
{
	struct lx_map *map = container_of(vma, struct lx_map, vma);
	unsigned long index = (address - vma->vm_start) >> PAGE_SHIFT;

	if (address < vma->vm_start || index >= map->pages)
		return VM_FAULT_SIGBUS;
	// the low bits say how DerpOS has to cache the page (LX_WRITE_COMBINE, LX_UNCACHED)
	map->frames[index] = pfn << PAGE_SHIFT | lx_caching_of(prot);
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

struct vm_area_struct *find_vma(struct mm_struct *mm, unsigned long address)
{
	return NULL;
}
EXPORT_SYMBOL(find_vma);

// the frames of a mapping are all there: the pfn of the page at `address`, if it is mapped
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

static int fault_page(struct lx_map *map, unsigned long i);

vm_fault_t handle_mm_fault(struct vm_area_struct *vma, unsigned long address, unsigned int flags,
			   struct pt_regs *regs)
{
	struct lx_map *map = container_of(vma, struct lx_map, vma);
	unsigned long index = (address - vma->vm_start) >> PAGE_SHIFT;

	if (address < vma->vm_start || index >= map->pages || (flags & FAULT_FLAG_WRITE && !(vma->vm_flags & VM_WRITE)))
		return VM_FAULT_SIGSEGV;
	return fault_page(map, index) ? VM_FAULT_SIGBUS : 0;
}
EXPORT_SYMBOL(handle_mm_fault);

// ---- objects that could move while a program has them mapped (TTM): pinned where they are (derpttm.c)
static struct lx_pinner *pinners;

void lx_add_pinner(struct lx_pinner *pinner)
{
	pinner->next = pinners;
	pinners = pinner;
}
EXPORT_SYMBOL(lx_add_pinner);

// DerpOS's own picture (kms.c): a driver whose objects move keeps it in place for as long as it is mapped
int lx_buffer_hold(struct drm_gem_object *object, bool hold)
{
	struct lx_pinner *pinner;

	for (pinner = pinners; pinner; pinner = pinner->next)
		if (pinner->hold && !strcmp(pinner->driver, object->dev->driver->name))
			return pinner->hold(object, hold);
	return 0;
}
EXPORT_SYMBOL(lx_buffer_hold);

void lx_map_close(void *mapping)
{
	struct lx_map *map = mapping;

	if (map->pinner)
		map->pinner->unpin(&map->vma, map->cookie, map->account);
	if (map->vma.vm_ops && map->vma.vm_ops->close)
		map->vma.vm_ops->close(&map->vma);
	fput(map->vma.vm_file);
	kvfree(map->frames);
	kfree(map);
	lx_files_reap();
}

// ---- a driver that fills a range of a mapping's page table entries itself (i915), while it handles a fault. The
// entries are made in a scratch entry and taken over into the mapping's frames.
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
			map->frames[(at - map->vma.vm_start) >> PAGE_SHIFT] =
				(unsigned long)pte_pfn(entry) << PAGE_SHIFT | lx_caching_of(pte_pgprot(entry));
	}
	return 0;
}
EXPORT_SYMBOL(apply_to_page_range);

void zap_vma_ptes(struct vm_area_struct *vma, unsigned long address, unsigned long size)
{
	struct lx_map *map = container_of(vma, struct lx_map, vma);
	unsigned long index = (address - vma->vm_start) >> PAGE_SHIFT;

	if (address < vma->vm_start)
		return;
	for (size >>= PAGE_SHIFT; size && index < map->pages; size--, index++)
		map->frames[index] = 0;
}
EXPORT_SYMBOL(zap_vma_ptes);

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
		return 0; // mmap itself put the page there (vm_insert_page)
	if (!vma->vm_ops || !vma->vm_ops->fault)
		return -ENODEV;
	{
		struct faulting entry = { .map = map, .task = current, .next = faulting }, **at;
		vm_fault_t result;

		faulting = &entry;
		result = vma->vm_ops->fault(&vmf);
		for (at = &faulting; *at != &entry; at = &(*at)->next)
			;
		*at = entry.next;
		if (result != VM_FAULT_NOPAGE)
			return -EFAULT;
	}
	return map->frames[i] ? 0 : -EFAULT;
}

// The first fault may move the object to where the CPU reaches it; then it is pinned there. It may have moved again
// while the pin waited for the object, which the same fault would then show: tried anew.
static int pin_in_place(struct lx_map *map, struct file *file)
{
	unsigned int attempt;

	for (attempt = 0; pinners && attempt < 3; attempt++) {
		struct lx_pinner *pinner;
		unsigned long first;
		int pinned = 0, error = fault_page(map, 0);

		if (error)
			return error;
		first = map->frames[0];
		for (pinner = pinners; pinner && !pinned; pinner = pinner->next) {
			pinned = pinner->pin(file, &map->vma, &map->cookie, &map->account);
			if (pinned > 0)
				map->pinner = pinner;
		}
		if (pinned <= 0)
			return pinned; // 0: not an object that moves
		memset(map->frames, 0, map->pages * sizeof(*map->frames));
		error = fault_page(map, 0);
		if (!error && map->frames[0] == first)
			return 0;
		map->pinner->unpin(&map->vma, map->cookie, map->account);
		map->pinner = NULL;
		if (error)
			return error;
		memset(map->frames, 0, map->pages * sizeof(*map->frames));
	}
	return pinners ? -EBUSY : 0;
}

static int fault_all(struct lx_map *map, struct file *file)
{
	unsigned long i;
	int error = pin_in_place(map, file);

	for (i = 0; !error && i < map->pages; i++) {
		error = fault_page(map, i);
		cond_resched();
	}
	return error;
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
	error = file->f_op->mmap(file, &map->vma); // checks that this client may map the object there
	if (error) {
		map->vma.vm_ops = NULL;
		lx_map_close(map);
		return error;
	}
	error = fault_all(map, file);
	if (error) {
		lx_map_close(map);
		return error;
	}
	return (long)map;
}

const unsigned long *lx_map_frames(void *mapping)
{
	return ((struct lx_map *)mapping)->frames;
}
