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
};

vm_fault_t vmf_insert_pfn(struct vm_area_struct *vma, unsigned long address, unsigned long pfn)
{
	struct lx_map *map = container_of(vma, struct lx_map, vma);
	unsigned long index = (address - vma->vm_start) >> PAGE_SHIFT;

	if (address < vma->vm_start || index >= map->pages)
		return VM_FAULT_SIGBUS;
	map->frames[index] = pfn << PAGE_SHIFT;
	return VM_FAULT_NOPAGE;
}

void lx_map_close(void *mapping)
{
	struct lx_map *map = mapping;

	if (map->vma.vm_ops && map->vma.vm_ops->close)
		map->vma.vm_ops->close(&map->vma);
	fput(map->vma.vm_file);
	kvfree(map->frames);
	kfree(map);
	lx_files_reap();
}

static int fault_all(struct lx_map *map)
{
	struct vm_area_struct *vma = &map->vma;
	unsigned long i;

	for (i = 0; i < map->pages; i++) {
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
		if (!map->frames[i])
			return -EFAULT;
		cond_resched();
	}
	return 0;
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
