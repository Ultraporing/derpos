// Character devices: numbers, `cdev`s and opening them. Programs do not see them yet (that is the driver capsule of
// #328); DerpOS's own tests open them.
#include <linux/cdev.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/kdev_t.h>
#include <linux/major.h>
#include <linux/module.h>
#include <linux/slab.h>
#include <drm/drm_ioctl.h> // DRM_MAJOR
#include "nv.h"

struct region {
	struct list_head list;
	dev_t first;
	unsigned int count;
};

static LIST_HEAD(regions);
static LIST_HEAD(cdevs);

static bool taken(dev_t first, unsigned int count)
{
	struct region *region;

	list_for_each_entry(region, &regions, list)
		if (first < region->first + region->count && region->first < first + count)
			return true;
	return MAJOR(first) == DRM_MAJOR;
}

int register_chrdev_region(dev_t first, unsigned int count, const char *name)
{
	struct region *region;

	if (!count || count > MINORMASK + 1 - MINOR(first))
		return -EINVAL;
	if (taken(first, count))
		return -EBUSY;
	region = kmalloc(sizeof(*region), GFP_KERNEL);
	if (!region)
		return -ENOMEM;
	region->first = first;
	region->count = count;
	list_add(&region->list, &regions);
	return 0;
}
EXPORT_SYMBOL(register_chrdev_region);

int alloc_chrdev_region(dev_t *dev, unsigned int base, unsigned int count, const char *name)
{
	unsigned int major;

	// the majors Linux hands out on request, from the top
	for (major = 254; major >= 234; major--) {
		dev_t first = MKDEV(major, base);
		int error;

		if (taken(MKDEV(major, 0), MINORMASK + 1))
			continue;
		error = register_chrdev_region(first, count, name);
		if (!error)
			*dev = first;
		return error;
	}
	return -EBUSY;
}
EXPORT_SYMBOL(alloc_chrdev_region);

void unregister_chrdev_region(dev_t first, unsigned int count)
{
	struct region *region, *next;

	list_for_each_entry_safe(region, next, &regions, list)
		if (region->first == first && region->count == count) {
			list_del(&region->list);
			kfree(region);
		}
}
EXPORT_SYMBOL(unregister_chrdev_region);

void cdev_init(struct cdev *cdev, const struct file_operations *fops)
{
	memset(cdev, 0, sizeof(*cdev));
	INIT_LIST_HEAD(&cdev->list);
	cdev->ops = fops;
}
EXPORT_SYMBOL(cdev_init);

int cdev_add(struct cdev *cdev, dev_t dev, unsigned int count)
{
	cdev->dev = dev;
	cdev->count = count;
	list_add(&cdev->list, &cdevs);
	return 0;
}
EXPORT_SYMBOL(cdev_add);

void cdev_del(struct cdev *cdev)
{
	if (cdev->list.next)
		list_del_init(&cdev->list);
}
EXPORT_SYMBOL(cdev_del);

struct file *lx_chr_open(dev_t dev)
{
	struct cdev *cdev;

	list_for_each_entry(cdev, &cdevs, list) {
		struct inode *inode;
		struct file *file;
		int error = 0;

		if (dev < cdev->dev || dev - cdev->dev >= cdev->count)
			continue;
		inode = alloc_anon_inode(NULL);
		if (IS_ERR(inode))
			return ERR_CAST(inode);
		inode->i_rdev = dev;
		inode->i_cdev = cdev;
		inode->i_mode = S_IFCHR | 0666;
		file = lx_file_new(cdev->ops, inode, O_RDWR); // an open may wait for the device
		if (IS_ERR(file)) {
			iput(inode);
			return file;
		}
		if (file->f_op->open)
			error = file->f_op->open(inode, file);
		if (error) {
			// nothing was opened: the release must not run
			static const struct file_operations none;

			file->f_op = &none;
			fput(file);
			lx_files_reap();
			return ERR_PTR(error);
		}
		return file;
	}
	return ERR_PTR(-ENXIO);
}
