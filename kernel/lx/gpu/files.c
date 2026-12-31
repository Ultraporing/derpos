// What DRM and dma-buf ask of the file system before programs can open a device (the next stage of #321): the
// character device is noted only, a file descriptor is refused, and the pseudo file system gives plain inodes.
#include <linux/anon_inodes.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/mount.h>
#include <linux/pseudo_fs.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include "gpu.h"

static struct super_block pseudo_super;
static struct vfsmount pseudo_mount = { .mnt_sb = &pseudo_super };

int __register_chrdev(unsigned int major, unsigned int first, unsigned int count, const char *name,
		      const struct file_operations *fops)
{
	return 0;
}

void __unregister_chrdev(unsigned int major, unsigned int first, unsigned int count, const char *name)
{
}

struct file *anon_inode_getfile(const char *name, const struct file_operations *fops, void *data, int flags)
{
	return ERR_PTR(-ENOSYS);
}

int get_unused_fd_flags(unsigned int flags)
{
	return -ENOSYS;
}

void put_unused_fd(unsigned int fd)
{
}

void fd_install(unsigned int fd, struct file *file)
{
}

struct fd fdget(unsigned int fd)
{
	return EMPTY_FD;
}

struct file *fget(unsigned int fd)
{
	return NULL;
}

// as fs/file.c: the count went below the last reference
bool __file_ref_put(file_ref_t *ref, unsigned long count)
{
	if (count != FILE_REF_NOREF)
		return false;
	atomic_long_set(&ref->refcnt, FILE_REF_DEAD);
	return true;
}

void fput(struct file *file)
{
	if (file_ref_put(&file->f_ref))
		lx_shmem_release(file);
}

struct vfsmount *kern_mount(struct file_system_type *type)
{
	return &pseudo_mount;
}

struct file *alloc_file_pseudo(struct inode *inode, struct vfsmount *mount, const char *name, int flags,
			       const struct file_operations *fops)
{
	return ERR_PTR(-ENOSYS);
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
}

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
	struct inode *inode = kzalloc(sizeof(*inode), GFP_KERNEL);

	if (!inode)
		return ERR_PTR(-ENOMEM);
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
