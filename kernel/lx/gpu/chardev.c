// What DerpOS calls for a program that uses a driver's file: open of /dev/dri, ioctl, read, poll and seek; mappings
// are mappings.c.
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/major.h>
#include <linux/module.h>
#include <linux/poll.h>
#include <linux/slab.h>
#include <drm/drm_device.h>
#include <drm/drm_drv.h>
#include <drm/drm_ioctl.h>
#include "derp.h"
#include "gpu.h"

// the test calls of `display selftest` (mm_test.c), 0 until it ran
long (*lx_test_ioctl)(struct file *file, unsigned int command, unsigned long argument);
EXPORT_SYMBOL(lx_test_ioctl);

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

	// drivers name the caller's memory by `current->mm`
	result = lx_mm_adopt();
	if (result)
		return result;
	result = -ENOTTY;
	get_file(file);
	if (lx_test_ioctl && _IOC_TYPE(command) == LX_TEST_IOCTL_TYPE)
		result = lx_test_ioctl(file, command, argument);
	else if (file->f_op->unlocked_ioctl)
		result = file->f_op->unlocked_ioctl(file, command, argument);
	{
		long failed = lx_user_maps_done();

		if (failed && result >= 0)
			result = failed;
	}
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
