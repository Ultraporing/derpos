// What DerpOS calls for a program that uses a driver's file: open of /dev/dri, ioctl, read, poll, seek, mmap. A
// mapping is a VMA as the drivers know it; its pages are all faulted in at once and DerpOS maps the frames.
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/major.h>
#include <linux/mm.h>
#include <linux/poll.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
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
	bool pinned;
	unsigned long account; // the program whose pins the mapping counts against
};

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

// ---- objects that could move while a program has them mapped (TTM): pinned where they are (derpttm.c)
static int (*pin_object)(struct vm_area_struct *vma);
static void (*unpin_object)(struct vm_area_struct *vma);

static int (*hold_buffer)(struct drm_gem_object *object, bool hold);

void lx_set_pinner(int (*pin)(struct vm_area_struct *vma), void (*unpin)(struct vm_area_struct *vma),
		   int (*hold)(struct drm_gem_object *object, bool hold))
{
	pin_object = pin;
	unpin_object = unpin;
	hold_buffer = hold;
}
EXPORT_SYMBOL(lx_set_pinner);

// DerpOS's own picture (kms.c): a driver whose objects move keeps it in place for as long as it is mapped
int lx_buffer_hold(struct drm_gem_object *object, bool hold)
{
	return hold_buffer ? hold_buffer(object, hold) : 0;
}
EXPORT_SYMBOL(lx_buffer_hold);

void lx_map_close(void *mapping)
{
	struct lx_map *map = mapping;

	if (map->pinned) {
		unpin_object(&map->vma);
		lx_pin_release(map->account, map->pages << PAGE_SHIFT);
		dk_uncharge(map->account, 0);
	}
	if (map->vma.vm_ops && map->vma.vm_ops->close)
		map->vma.vm_ops->close(&map->vma);
	fput(map->vma.vm_file);
	kvfree(map->frames);
	kfree(map);
	lx_files_reap();
}

static int fault_page(struct lx_map *map, unsigned long i)
{
	struct vm_area_struct *vma = &map->vma;
	struct vm_fault vmf = {
		.vma = vma,
		.address = vma->vm_start + (i << PAGE_SHIFT),
		.pgoff = vma->vm_pgoff + i,
		.flags = FAULT_FLAG_USER,
	};

	if (!vma->vm_ops || !vma->vm_ops->fault)
		return -ENODEV;
	if (!map->frames[i] && vma->vm_ops->fault(&vmf) != VM_FAULT_NOPAGE)
		return -EFAULT;
	return map->frames[i] ? 0 : -EFAULT;
}

// The first fault may move the object to where the CPU reaches it; then it is pinned there. It may have moved again
// while the pin waited for the object, which the same fault would then show: tried anew.
static int pin_and_check(struct lx_map *map)
{
	unsigned int attempt;

	for (attempt = 0; attempt < 3; attempt++) {
		unsigned long first;
		int pinned, error = fault_page(map, 0);

		if (error)
			return error;
		first = map->frames[0];
		pinned = pin_object(&map->vma);
		if (pinned <= 0)
			return pinned; // 0: not an object that moves
		memset(map->frames, 0, map->pages * sizeof(*map->frames));
		map->pinned = true;
		error = fault_page(map, 0);
		if (!error && map->frames[0] == first)
			return 0;
		map->pinned = false;
		unpin_object(&map->vma);
		if (error)
			return error;
		memset(map->frames, 0, map->pages * sizeof(*map->frames));
	}
	return -EBUSY;
}

// the mapping counts against its program's pins from before the object is pinned
static int pin_in_place(struct lx_map *map)
{
	unsigned long bytes = map->pages << PAGE_SHIFT;
	int error;

	if (!pin_object)
		return 0;
	map->account = dk_charge(0);
	if (map->account == ~0UL)
		return -ENOMEM;
	if (!lx_pin_reserve(map->account, bytes)) {
		dk_uncharge(map->account, 0);
		return -ENOMEM;
	}
	error = pin_and_check(map);
	if (!map->pinned) {
		lx_pin_release(map->account, bytes);
		dk_uncharge(map->account, 0);
	}
	return error;
}

static int fault_all(struct lx_map *map)
{
	unsigned long i;
	int error = pin_in_place(map);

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
	error = file->f_op->mmap(file, &map->vma); // checks that this client may map the object there
	if (error) {
		map->vma.vm_ops = NULL;
		lx_map_close(map);
		return error;
	}
	error = fault_all(map);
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
