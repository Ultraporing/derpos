// Files a driver opens itself (by path, in DerpOS's file system, or without a name in memory), and descriptors of the
// calling program.
#include <linux/fdtable.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/module.h>
#include <linux/shmem_fs.h>
#include <linux/slab.h>
#include <linux/uio.h>
#include "nv.h"

static ssize_t path_read(struct file *file, char __user *to, size_t count, loff_t *at)
{
	return -EINVAL; // read with kernel_read only
}

static int path_release(struct inode *inode, struct file *file)
{
	kfree(file->private_data);
	return 0;
}

static const struct file_operations path_fops = { .read = path_read, .release = path_release };

struct file *filp_open(const char *path, int flags, umode_t mode)
{
	struct inode *inode;
	struct file *file;
	size_t length = strlen(path);
	long size, error;
	char *name;

	// a file without a name lives in memory
	if ((flags & O_TMPFILE) == O_TMPFILE)
		return shmem_file_setup("tmp", 0, 0);
	LX_ACROSS(size, dk_file_size(path, length));
	if (size < 0 && !(flags & O_CREAT))
		return ERR_PTR(size);
	if (size >= 0 && flags & O_CREAT && flags & O_EXCL)
		return ERR_PTR(-EEXIST);
	if (size < 0 || flags & O_TRUNC) {
		LX_ACROSS(error, dk_file_truncate(path, length, 0));
		if (error)
			return ERR_PTR(error);
		size = 0;
	}
	name = kstrdup(path, GFP_KERNEL);
	inode = alloc_anon_inode(NULL);
	if (!name || IS_ERR(inode))
		goto no_memory;
	inode->i_mode = S_IFREG | 0600;
	inode->i_size = size;
	file = lx_file_new(&path_fops, inode, flags);
	if (IS_ERR(file))
		goto no_memory;
	file->private_data = name;
	return file;
no_memory:
	if (!IS_ERR_OR_NULL(inode))
		iput(inode);
	kfree(name);
	return ERR_PTR(-ENOMEM);
}
EXPORT_SYMBOL(filp_open);

int filp_close(struct file *file, fl_owner_t owner)
{
	fput(file);
	return 0;
}
EXPORT_SYMBOL(filp_close);

// one transfer of at most 1 MiB, which DerpOS takes at once
static ssize_t path_transfer(struct file *file, void *data, size_t count, loff_t *at, bool write)
{
	const char *path = file->private_data;
	ssize_t done = 0;

	while (count) {
		size_t part = min_t(size_t, count, SZ_1M);
		long result;

		if (write)
			LX_ACROSS(result, dk_file_write(path, strlen(path), *at, data + done, part));
		else
			LX_ACROSS(result, dk_file_read(path, strlen(path), *at, data + done, part));
		if (result < 0)
			return done ? done : result;
		done += result;
		count -= result;
		*at += result;
		if (result < part)
			break;
	}
	if (write && *at > file_inode(file)->i_size)
		file_inode(file)->i_size = *at;
	return done;
}

static ssize_t transfer(struct file *file, void *data, size_t count, loff_t *at, bool write)
{
	ssize_t done = lx_shmem_copy(file, data, count, at, write);
	struct kvec buffer = { .iov_base = data, .iov_len = count };
	struct iov_iter iter;
	struct kiocb iocb = { .ki_filp = file, .ki_pos = *at };

	if (done != -EOPNOTSUPP)
		return done;
	if (file->f_op == &path_fops)
		return path_transfer(file, data, count, at, write);
	if (!(write ? file->f_op->write_iter : file->f_op->read_iter))
		return -EINVAL;
	iov_iter_kvec(&iter, write ? ITER_SOURCE : ITER_DEST, &buffer, 1, count);
	done = write ? file->f_op->write_iter(&iocb, &iter) : file->f_op->read_iter(&iocb, &iter);
	if (done > 0)
		*at = iocb.ki_pos;
	return done;
}

ssize_t kernel_read(struct file *file, void *to, size_t count, loff_t *at)
{
	return *at < 0 ? -EINVAL : transfer(file, to, count, at, false);
}
EXPORT_SYMBOL(kernel_read);

ssize_t kernel_write(struct file *file, const void *from, size_t count, loff_t *at)
{
	return *at < 0 ? -EINVAL : transfer(file, (void *)from, count, at, true);
}
EXPORT_SYMBOL(kernel_write);

// only room for later writes (no holes, no flags)
int vfs_fallocate(struct file *file, int mode, loff_t offset, loff_t length)
{
	loff_t end = offset + length;
	long error;

	if (mode)
		return -EOPNOTSUPP;
	if (offset < 0 || length <= 0 || end < 0)
		return -EINVAL;
	if (end <= file_inode(file)->i_size)
		return 0;
	if (file->f_op != &path_fops)
		return lx_shmem_resize(file, end);
	LX_ACROSS(error, dk_file_truncate(file->private_data, strlen(file->private_data), end));
	if (!error)
		file_inode(file)->i_size = end;
	return error;
}
EXPORT_SYMBOL(vfs_fallocate);

struct file *shmem_kernel_file_setup(const char *name, loff_t size, unsigned long flags)
{
	return shmem_file_setup(name, size, flags);
}
EXPORT_SYMBOL(shmem_kernel_file_setup);

// ---- the calling program's descriptors: those that are a driver's files
int close_fd(unsigned int fd)
{
	int result;

	LX_ACROSS(result, dk_fd_close(fd));
	return result;
}
EXPORT_SYMBOL(close_fd);

int iterate_fd(struct files_struct *files, unsigned int from, int (*call)(const void *, struct file *, unsigned int),
	       const void *argument)
{
	int fd, result = 0;

	LX_ACROSS(fd, dk_fd_next(from));
	while (fd >= 0 && !result) {
		struct file *file = fget(fd);
		unsigned int next = fd + 1;

		if (file) {
			result = call(argument, file, fd);
			fput(file);
		}
		LX_ACROSS(fd, dk_fd_next(next));
	}
	return result;
}
EXPORT_SYMBOL(iterate_fd);
