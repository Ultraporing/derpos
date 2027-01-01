// Platform devices (parts of a card that its driver describes as devices of their own) and what drivers are told
// about devices coming and going.
#include <linux/component.h>
#include <linux/device.h>
#include <linux/device/bus.h>
#include <linux/kref.h>
#include <linux/notifier.h>
#include <linux/platform_device.h>
#include <linux/regmap.h>
#include <linux/slab.h>
#include <linux/property.h>
#include "derp.h"
#include "gpu.h"

// ---- who asked to hear about the devices of a bus
static struct listener {
	const struct bus_type *bus;
	struct notifier_block *block;
	struct listener *next;
} *listeners;

int bus_register_notifier(const struct bus_type *bus, struct notifier_block *block)
{
	struct listener *entry = kzalloc(sizeof(*entry), GFP_KERNEL);

	if (!entry)
		return -ENOMEM;
	entry->bus = bus;
	entry->block = block;
	entry->next = listeners;
	listeners = entry;
	return 0;
}
EXPORT_SYMBOL(bus_register_notifier);

int bus_unregister_notifier(const struct bus_type *bus, struct notifier_block *block)
{
	struct listener **at, *entry;

	for (at = &listeners; (entry = *at); at = &entry->next)
		if (entry->bus == bus && entry->block == block) {
			*at = entry->next;
			kfree(entry);
			return 0;
		}
	return -ENOENT;
}
EXPORT_SYMBOL(bus_unregister_notifier);

void lx_bus_tell(struct device *dev, unsigned long what)
{
	struct listener *entry, *next;

	for (entry = listeners; entry; entry = next) {
		next = entry->next; // a listener may leave from inside its call
		if (dev->bus && entry->bus == dev->bus)
			entry->block->notifier_call(entry->block, what, dev);
	}
}

// ---- platform devices. No driver of theirs is built, so they are registered and stay without one.
const struct bus_type platform_bus_type = { .name = "platform" };
EXPORT_SYMBOL(platform_bus_type);

// the last reference is gone: the caller's, and one the registration holds (`kobj.kref` counts them)
static void release(struct device *dev)
{
	struct platform_device *pdev = to_platform_device(dev);

	kfree(pdev->dev.platform_data);
	kfree(pdev->resource);
	kfree(pdev->dev.kobj.name);
	kfree(pdev);
}

static void gone(struct kref *kref)
{
	struct device *dev = container_of(kref, struct device, kobj.kref);

	dev->release(dev);
}

struct platform_device *platform_device_alloc(const char *name, int id)
{
	struct platform_device *pdev = kzalloc(sizeof(*pdev) + strlen(name) + 1, GFP_KERNEL);

	if (!pdev)
		return NULL;
	strcpy((char *)(pdev + 1), name);
	pdev->name = (char *)(pdev + 1);
	pdev->id = id;
	device_initialize(&pdev->dev);
	kref_init(&pdev->dev.kobj.kref);
	pdev->dev.release = release;
	return pdev;
}
EXPORT_SYMBOL(platform_device_alloc);

int platform_device_add_resources(struct platform_device *pdev, const struct resource *resources, unsigned int count)
{
	struct resource *copy = NULL;

	if (resources) {
		copy = kmemdup(resources, count * sizeof(*resources), GFP_KERNEL);
		if (!copy)
			return -ENOMEM;
	}
	kfree(pdev->resource);
	pdev->resource = copy;
	pdev->num_resources = copy ? count : 0;
	return 0;
}
EXPORT_SYMBOL(platform_device_add_resources);

int platform_device_add(struct platform_device *pdev)
{
	int error = pdev->id == PLATFORM_DEVID_NONE ? dev_set_name(&pdev->dev, "%s", pdev->name)
						     : dev_set_name(&pdev->dev, "%s.%d", pdev->name, pdev->id);

	pdev->dev.bus = &platform_bus_type;
	if (!error)
		error = device_add(&pdev->dev);
	if (!error)
		kref_get(&pdev->dev.kobj.kref);
	return error;
}
EXPORT_SYMBOL(platform_device_add);

void platform_device_put(struct platform_device *pdev)
{
	if (!IS_ERR_OR_NULL(pdev))
		kref_put(&pdev->dev.kobj.kref, gone);
}
EXPORT_SYMBOL(platform_device_put);

// takes the device off the bus and drops the caller's reference
void platform_device_unregister(struct platform_device *pdev)
{
	if (IS_ERR_OR_NULL(pdev))
		return;
	device_unregister(&pdev->dev);
	platform_device_put(pdev); // the registration's
	platform_device_put(pdev); // the caller's
}
EXPORT_SYMBOL(platform_device_unregister);

// ---- what there is not: descriptions of devices that firmware would give, and the register maps built on them. A
// driver that needs one is told so (xe: the microcontroller of add-in cards that it reaches over I2C).
struct fwnode_handle *fwnode_create_software_node(const struct property_entry *properties,
						  const struct fwnode_handle *parent)
{
	return ERR_PTR(-EOPNOTSUPP);
}
EXPORT_SYMBOL(fwnode_create_software_node);

void fwnode_remove_software_node(struct fwnode_handle *fwnode)
{
}
EXPORT_SYMBOL(fwnode_remove_software_node);

struct regmap *__devm_regmap_init(struct device *dev, const struct regmap_bus *bus, void *bus_context,
				  const struct regmap_config *config, struct lock_class_key *lock_key,
				  const char *lock_name)
{
	return ERR_PTR(-EOPNOTSUPP);
}
EXPORT_SYMBOL(__devm_regmap_init);
