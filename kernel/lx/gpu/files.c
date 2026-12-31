// The part of the file system that DRM and dma-buf ask for: character devices, files without a name (dma-buf, sync
// files), their reference counts, and descriptors, which are DerpOS's (the calling program's table).
#include <linux/anon_inodes.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/llist.h>
#include <linux/module.h>
#include <linux/mount.h>
#include <linux/pseudo_fs.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/workqueue.h>
#include <drm/drm_ioctl.h>
#include "derp.h"
#include "gpu.h"
#include "../emul/lx_sched.h"

static struct super_block pseudo_super;
static struct vfsmount pseudo_mount = { .mnt_sb = &pseudo_super };

const struct file_operations *lx_drm_fops; // of major 226: drm_stub_open

struct lx_file {
	struct file file;
	struct dentry dentry;
	struct llist_node dead;
};

int __register_chrdev(unsigned int major, unsigned int first, unsigned int count, const char *name,
		      const struct file_operations *fops)
{
	if (major == DRM_MAJOR)
		lx_drm_fops = fops;
	return 0;
}

void __unregister_chrdev(unsigned int major, unsigned int first, unsigned int count, const char *name)
{
}

// a file with one reference; it takes the inode over
struct file *lx_file_new(const struct file_operations *fops, struct inode *inode, int flags)
{
	struct lx_file *own = kzalloc(sizeof(*own), GFP_KERNEL);

	if (!own)
		return ERR_PTR(-ENOMEM);
	own->file.f_op = fops;
	own->file.f_inode = inode;
	own->file.f_mapping = inode->i_mapping;
	own->file.f_flags = flags;
	own->file.f_mode = OPEN_FMODE(flags) | FMODE_LSEEK;
	own->file.__f_path.dentry = &own->dentry;
	own->file.__f_path.mnt = &pseudo_mount;
	own->dentry.d_inode = inode;
	spin_lock_init(&own->file.f_lock);
	file_ref_init(&own->file.f_ref, 1);
	return &own->file;
}

struct file *anon_inode_getfile(const char *name, const struct file_operations *fops, void *data, int flags)
{
	struct inode *inode = alloc_anon_inode(&pseudo_super);
	struct file *file;

	if (IS_ERR(inode))
		return ERR_CAST(inode);
	file = lx_file_new(fops, inode, flags & (O_ACCMODE | O_NONBLOCK));
	if (IS_ERR(file))
		iput(inode);
	else
		file->private_data = data;
	return file;
}

struct file *alloc_file_pseudo(struct inode *inode, struct vfsmount *mount, const char *name, int flags,
			       const struct file_operations *fops)
{
	return lx_file_new(fops, inode, flags);
}

// ---- the last reference. As Linux, the release runs later (at the end of the call into the drivers or from a work
// item), never inside whatever lock the last fput was made under.
static LLIST_HEAD(dead);

void lx_files_reap(void)
{
	struct llist_node *list;

	while ((list = llist_del_all(&dead))) {
		struct lx_file *own, *next;

		llist_for_each_entry_safe(own, next, list, dead) {
			struct file *file = &own->file;
			struct inode *inode = file->f_inode;
			const struct file_operations *fops = file->f_op;

			if (fops->release)
				fops->release(inode, file);
			lx_dma_buf_release(file);
			fops_put(fops);
			iput(inode);
			kfree(own);
		}
	}
}

static void reap(struct work_struct *work)
{
	lx_files_reap();
}
static DECLARE_WORK(reaper, reap);

void fput(struct file *file)
{
	if (!file_ref_put(&file->f_ref) || lx_shmem_release(file))
		return;
	llist_add(&container_of(file, struct lx_file, file)->dead, &dead);
	schedule_work(&reaper);
}

// as fs/file.c: the count went below the last reference
bool __file_ref_put(file_ref_t *ref, unsigned long count)
{
	if (count != FILE_REF_NOREF)
		return false;
	atomic_long_set(&ref->refcnt, FILE_REF_DEAD);
	return true;
}

// ---- descriptors. DerpOS may make us wait for the program's table: `current` is ours again afterwards.
#define ACROSS(result, call)                      \
	do {                                      \
		struct task_struct *me = derp_current_task; \
		int count = __preempt_count;      \
		result = call;                    \
		derp_current_task = me;           \
		__preempt_count = count;          \
	} while (0)

int get_unused_fd_flags(unsigned int flags)
{
	int fd;

	ACROSS(fd, dk_fd_reserve(flags));
	return fd;
}

void put_unused_fd(unsigned int fd)
{
	int unused;

	ACROSS(unused, (dk_fd_release(fd), 0));
}

void fd_install(unsigned int fd, struct file *file)
{
	int refused;

	ACROSS(refused, dk_fd_install(fd, file, !!(file->f_mode & FMODE_WRITE), file_inode(file)->i_ino));
	if (refused)
		fput(file); // the program closed or reused the number meanwhile
}

struct file *fget(unsigned int fd)
{
	struct file *file;

	ACROSS(file, dk_fd_file(fd));
	return file ? get_file(file) : NULL;
}

struct fd fdget(unsigned int fd)
{
	struct file *file = fget(fd);

	return file ? (struct fd){ (unsigned long)file | FDPUT_FPUT } : EMPTY_FD;
}

struct vfsmount *kern_mount(struct file_system_type *type)
{
	return &pseudo_mount;
}

char *dynamic_dname(char *buffer, int length, const char *format, ...)
{
	return buffer;
}

void inode_set_bytes(struct inode *inode, loff_t bytes)
{
}

void vma_set_file(struct vm_area_struct *vma, struct file *file)
{
	get_file(file);
	swap(vma->vm_file, file);
	fput(file);
}

// leases (DRM_IOCTL_MODE_CREATE_LEASE) are not supported
struct file *dentry_open(const struct path *path, int flags, const struct cred *cred)
{
	return ERR_PTR(-ENOSYS);
}

int simple_pin_fs(struct file_system_type *type, struct vfsmount **mount, int *count)
{
	*mount = &pseudo_mount;
	(*count)++;
	return 0;
}

void simple_release_fs(struct vfsmount **mount, int *count)
{
	if (!--*count)
		*mount = NULL;
}

struct pseudo_fs_context *init_pseudo(struct fs_context *context, unsigned long magic)
{
	return NULL;
}

void kill_anon_super(struct super_block *super)
{
}

struct inode *alloc_anon_inode(struct super_block *super)
{
	// above dma-buf's own numbers, which it counts from 1
	static atomic64_t numbers = ATOMIC64_INIT(1L << 32);
	struct inode *inode = kzalloc(sizeof(*inode), GFP_KERNEL);

	if (!inode)
		return ERR_PTR(-ENOMEM);
	inode->i_ino = atomic64_inc_return(&numbers);
	inode->i_sb = super;
	inode->i_mapping = &inode->i_data;
	inode->i_data.host = inode;
	xa_init(&inode->i_data.i_pages);
	return inode;
}

void iput(struct inode *inode)
{
	kfree(inode);
}

loff_t noop_llseek(struct file *file, loff_t offset, int whence)
{
	return file->f_pos;
}

void __seq_puts(struct seq_file *seq, const char *text)
{
}
