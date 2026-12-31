// The driver core as far as virtio and DRM need it: buses with match and probe, devices, classes, devres. There is no
// sysfs and nothing is ever unplugged, so devices and what was allocated for them stay.
#include <linux/component.h>
#include <linux/device.h>
#include <linux/device/bus.h>
#include <linux/device/class.h>
#include <linux/device/driver.h>
#include <linux/property.h>
#include <linux/slab.h>
#include "derp.h"

struct node {
	struct list_head list;
	void *of; // a device or a driver
};

static LIST_HEAD(devices);
static LIST_HEAD(drivers);

static int remember(struct list_head *list, void *of)
{
	struct node *node = kmalloc(sizeof(*node), GFP_KERNEL);

	if (!node)
		return -ENOMEM;
	node->of = of;
	list_add_tail(&node->list, list);
	return 0;
}

static void forget(struct list_head *list, const void *of)
{
	struct node *node, *next;

	list_for_each_entry_safe(node, next, list, list)
		if (node->of == of) {
			list_del(&node->list);
			kfree(node);
		}
}

static void bind(struct device *dev, struct device_driver *drv)
{
	int error;

	if (dev->driver || !dev->bus || drv->bus != dev->bus)
		return;
	if (dev->bus->match && dev->bus->match(dev, drv) <= 0)
		return;
	dev->driver = drv;
	error = dev->bus->probe ? dev->bus->probe(dev) : drv->probe ? drv->probe(dev) : 0;
	if (error) {
		pr_warn("%s: probe of %s failed with error %d\n", drv->name, dev_name(dev), error);
		dev->driver = NULL;
	}
}

static void unbind(struct device *dev)
{
	if (!dev->driver)
		return;
	if (dev->bus && dev->bus->remove)
		dev->bus->remove(dev);
	else if (dev->driver->remove)
		dev->driver->remove(dev);
	dev->driver = NULL;
}

int bus_register(const struct bus_type *bus)
{
	return 0;
}

void bus_unregister(const struct bus_type *bus)
{
}

int driver_register(struct device_driver *drv)
{
	struct node *node;
	int error = remember(&drivers, drv);

	if (error)
		return error;
	list_for_each_entry(node, &devices, list)
		bind(node->of, drv);
	return 0;
}

void driver_unregister(struct device_driver *drv)
{
	struct node *node;

	list_for_each_entry(node, &devices, list)
		if (((struct device *)node->of)->driver == drv)
			unbind(node->of);
	forget(&drivers, drv);
}

void device_initialize(struct device *dev)
{
	mutex_init(&dev->mutex);
	spin_lock_init(&dev->devres_lock);
	INIT_LIST_HEAD(&dev->devres_head);
}

int device_add(struct device *dev)
{
	struct node *node;
	int error;

	if (!dev_name(dev) && dev->init_name)
		error = dev_set_name(dev, "%s", dev->init_name);
	error = remember(&devices, dev);
	if (error)
		return error;
	list_for_each_entry(node, &drivers, list)
		bind(dev, node->of);
	return 0;
}

int device_register(struct device *dev)
{
	device_initialize(dev);
	return device_add(dev);
}

void device_unregister(struct device *dev)
{
	unbind(dev);
	forget(&devices, dev);
}

struct device *get_device(struct device *dev)
{
	return dev;
}

int dev_set_name(struct device *dev, const char *format, ...)
{
	va_list args;
	const char *name;

	va_start(args, format);
	name = kvasprintf(GFP_KERNEL, format, args);
	va_end(args);
	if (!name)
		return -ENOMEM;
	dev->kobj.name = name;
	return 0;
}

struct class *class_create(const char *name)
{
	struct class *cls = kzalloc(sizeof(*cls), GFP_KERNEL);

	if (!cls)
		return ERR_PTR(-ENOMEM);
	cls->name = name;
	return cls;
}

void class_destroy(const struct class *cls)
{
	if (!IS_ERR_OR_NULL(cls))
		kfree(cls);
}

int class_create_file_ns(const struct class *cls, const struct class_attribute *attr, const struct ns_common *ns)
{
	return 0;
}

void class_remove_file_ns(const struct class *cls, const struct class_attribute *attr, const struct ns_common *ns)
{
}

ssize_t show_class_attr_string(const struct class *cls, const struct class_attribute *attr, char *buf)
{
	return 0;
}

// no composite devices
int component_add(struct device *dev, const struct component_ops *ops)
{
	return 0;
}

void component_del(struct device *dev, const struct component_ops *ops)
{
}

// ---- devres: what belongs to a device; released only on request, as no device goes away
struct devres {
	struct list_head list;
	dr_release_t release;
	u8 data[] __aligned(ARCH_DMA_MINALIGN);
};

void *__devres_alloc_node(dr_release_t release, size_t size, gfp_t gfp, int nid, const char *name)
{
	struct devres *res = kzalloc(struct_size(res, data, size), gfp);

	if (!res)
		return NULL;
	INIT_LIST_HEAD(&res->list);
	res->release = release;
	return res->data;
}

void devres_add(struct device *dev, void *data)
{
	list_add_tail(&container_of(data, struct devres, data)->list, &dev->devres_head);
}

void devres_free(void *data)
{
	if (data)
		kfree(container_of(data, struct devres, data));
}

void devm_release_action(struct device *dev, void (*action)(void *), void *data)
{
	action(data);
}

// ---- firmware descriptions: none
bool device_property_present(const struct device *dev, const char *name)
{
	return false;
}

bool fwnode_device_is_available(const struct fwnode_handle *fwnode)
{
	return false;
}

struct fwnode_handle *fwnode_find_reference(const struct fwnode_handle *fwnode, const char *name, unsigned int index)
{
	return ERR_PTR(-ENOENT);
}

int kobject_uevent_env(struct kobject *kobj, enum kobject_action action, char *envp[])
{
	return 0;
}

int add_uevent_var(struct kobj_uevent_env *env, const char *format, ...)
{
	return 0;
}

MODULE_DESCRIPTION("DerpOS: Linux driver interfaces for GPUs");
MODULE_LICENSE("GPL");
