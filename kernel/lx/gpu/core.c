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
#include "gpu.h"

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
	lx_bus_tell(dev, BUS_NOTIFY_BIND_DRIVER);
	error = dev->bus->probe ? dev->bus->probe(dev) : drv->probe ? drv->probe(dev) : 0;
	if (error) {
		pr_warn("%s: probe of %s failed with error %d\n", drv->name, dev_name(dev), error);
		dev->driver = NULL;
		lx_bus_tell(dev, BUS_NOTIFY_DRIVER_NOT_BOUND);
		return;
	}
	lx_bus_tell(dev, BUS_NOTIFY_BOUND_DRIVER);
}

static void unbind(struct device *dev)
{
	if (!dev->driver)
		return;
	lx_bus_tell(dev, BUS_NOTIFY_UNBIND_DRIVER);
	if (dev->bus && dev->bus->remove)
		dev->bus->remove(dev);
	else if (dev->driver->remove)
		dev->driver->remove(dev);
	dev->driver = NULL;
	lx_bus_tell(dev, BUS_NOTIFY_UNBOUND_DRIVER);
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

struct device_driver *driver_find(const char *name, const struct bus_type *bus)
{
	struct node *node;

	list_for_each_entry(node, &drivers, list) {
		struct device_driver *drv = node->of;

		if (drv->bus == bus && !strcmp(drv->name, name))
			return drv;
	}
	return NULL;
}

void device_link_remove(void *consumer, struct device *supplier)
{
	// no link was ever made (device_link_add)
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
	lx_bus_tell(dev, BUS_NOTIFY_ADD_DEVICE);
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
	struct node *node;

	unbind(dev);
	list_for_each_entry(node, &devices, list)
		if (node->of == dev) {
			lx_bus_tell(dev, BUS_NOTIFY_DEL_DEVICE);
			break;
		}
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

// no composite devices: a part is there, and no aggregate driver (audio, HDCP) ever asks for it
int component_add(struct device *dev, const struct component_ops *ops)
{
	return 0;
}

int component_add_typed(struct device *dev, const struct component_ops *ops, int subcomponent)
{
	return 0;
}

void component_del(struct device *dev, const struct component_ops *ops)
{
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

// there is no netlink socket anyone listens on for events
int kobject_uevent(struct kobject *kobj, enum kobject_action action)
{
	return 0;
}

// ---- walking the registered devices and drivers
int bus_for_each_dev(const struct bus_type *bus, struct device *start, void *data, device_iter_t fn)
{
	struct node *node;
	int error = 0;

	list_for_each_entry(node, &devices, list) {
		struct device *dev = node->of;

		if (start) {
			start = start == dev ? NULL : start;
			continue;
		}
		if (dev->bus == bus && (error = fn(dev, data)))
			break;
	}
	return error;
}

int bus_for_each_drv(const struct bus_type *bus, struct device_driver *start, void *data,
		     int (*fn)(struct device_driver *, void *))
{
	struct node *node;
	int error = 0;

	list_for_each_entry(node, &drivers, list) {
		struct device_driver *drv = node->of;

		if (start) {
			start = start == drv ? NULL : start;
			continue;
		}
		if (drv->bus == bus && (error = fn(drv, data)))
			break;
	}
	return error;
}

// the first device after `start` that `match` takes, of this bus, class or parent (NULL: any)
static struct device *find(const struct bus_type *bus, const struct class *cls, const struct device *parent,
			   const struct device *start, const void *data, device_match_t match)
{
	struct node *node;

	list_for_each_entry(node, &devices, list) {
		struct device *dev = node->of;

		if (start) {
			start = start == dev ? NULL : start;
			continue;
		}
		if ((bus && dev->bus != bus) || (cls && dev->class != cls) || (parent && dev->parent != parent))
			continue;
		if (match(dev, data))
			return get_device(dev);
	}
	return NULL;
}

struct device *bus_find_device(const struct bus_type *bus, struct device *start, const void *data,
			       device_match_t match)
{
	return find(bus, NULL, NULL, start, data, match);
}

struct device *class_find_device(const struct class *cls, const struct device *start, const void *data,
				 device_match_t match)
{
	return find(NULL, cls, NULL, start, data, match);
}

struct device *device_find_child(struct device *parent, const void *data, device_match_t match)
{
	return parent ? find(NULL, NULL, parent, NULL, data, match) : NULL;
}

int device_for_each_child(struct device *parent, void *data, device_iter_t fn)
{
	struct node *node;
	int error = 0;

	list_for_each_entry(node, &devices, list) {
		struct device *dev = node->of;

		if (dev->parent == parent && (error = fn(dev, data)))
			break;
	}
	return error;
}

int device_match_name(struct device *dev, const void *name)
{
	return sysfs_streq(dev_name(dev), name);
}

int device_match_of_node(struct device *dev, const void *node)
{
	return node && dev->of_node == node;
}

int device_match_fwnode(struct device *dev, const void *fwnode)
{
	return fwnode && dev_fwnode(dev) == fwnode;
}

int class_register(const struct class *cls)
{
	return 0;
}

void class_unregister(const struct class *cls)
{
}

// without sysfs a group of attributes is nothing, as in Linux built that way
int devm_device_add_group(struct device *dev, const struct attribute_group *group)
{
	return 0;
}

// no power management: a supplier needs no link to be there
struct device_link *device_link_add(struct device *consumer, struct device *supplier, u32 flags)
{
	return NULL;
}

void device_link_del(struct device_link *link)
{
}

// ---- firmware descriptions (ACPI, device tree): there are none
void device_set_node(struct device *dev, struct fwnode_handle *fwnode)
{
	dev->fwnode = fwnode;
}

struct fwnode_handle *fwnode_handle_get(struct fwnode_handle *fwnode)
{
	return fwnode;
}

const void *device_get_match_data(const struct device *dev)
{
	return NULL;
}

int fwnode_irq_get_byname(const struct fwnode_handle *fwnode, const char *name)
{
	return -EINVAL;
}

int device_property_read_string(const struct device *dev, const char *name, const char **value)
{
	return -EINVAL;
}

int device_property_read_u32_array(const struct device *dev, const char *name, u32 *values, size_t count)
{
	return -EINVAL;
}

int device_add_software_node(struct device *dev, const struct software_node *node)
{
	return -EOPNOTSUPP;
}

void device_remove_software_node(struct device *dev)
{
}

bool is_software_node(const struct fwnode_handle *fwnode)
{
	return false;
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
