// Managed resources (devres): what a driver allocated for a device, released in reverse order when its probe fails or
// a group of them is released. No device goes away otherwise, so there is no removal.
#include <linux/device.h>
#include <linux/interrupt.h>
#include <linux/slab.h>
#include <linux/string.h>
#include "derp.h"

struct devres {
	struct list_head list;
	dr_release_t release;
	u8 data[] __aligned(ARCH_DMA_MINALIGN);
};

// a group is a marker in the list: it opens here and, once closed, has a second marker behind its last member
struct group {
	struct devres node; // .release == group_marker; its data is not used
	void *id;
	bool closes; // the marker behind the group, not the one in front
};

static void group_marker(struct device *dev, void *data)
{
}

// Not every `struct device` here went through device_initialize (usb.c, usb_desc.c): an all zero list is an empty one.
static struct list_head *head_of(struct device *dev)
{
	if (!dev->devres_head.next)
		INIT_LIST_HEAD(&dev->devres_head);
	return &dev->devres_head;
}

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
	list_add_tail(&container_of(data, struct devres, data)->list, head_of(dev));
}

void devres_free(void *data)
{
	if (data)
		kfree(container_of(data, struct devres, data));
}

static void run_and_free(struct device *dev, struct devres *res)
{
	list_del(&res->list);
	if (res->release != group_marker)
		res->release(dev, res->data);
	// a group marker is the first member of its `struct group`: the same pointer
	kfree(res);
}

// releases everything from the entry behind `after` to the one before `end`, newest first
static void release_range(struct device *dev, struct list_head *after, struct list_head *end)
{
	while (end->prev != after)
		run_and_free(dev, list_entry(end->prev, struct devres, list));
}

void lx_devres_release_all(struct device *dev)
{
	release_range(dev, head_of(dev), head_of(dev));
}

static struct group *marker(struct device *dev, void *id, bool closes)
{
	struct devres *res;

	// the newest first: without an id the latest open group is meant
	list_for_each_entry_reverse(res, head_of(dev), list) {
		struct group *group = (struct group *)res;

		if (res->release != group_marker || group->closes != closes)
			continue;
		if (!id || group->id == id)
			return group;
	}
	return NULL;
}

static struct group *new_marker(struct device *dev, void *id, bool closes, gfp_t gfp)
{
	struct group *group = kzalloc(sizeof(*group), gfp);

	if (!group)
		return NULL;
	group->node.release = group_marker;
	group->id = id ? id : group;
	group->closes = closes;
	list_add_tail(&group->node.list, head_of(dev));
	return group;
}

void *devres_open_group(struct device *dev, void *id, gfp_t gfp)
{
	struct group *group = new_marker(dev, id, false, gfp);

	return group ? group->id : NULL;
}

// the latest group of this id that has no closing marker yet
static struct group *open_group(struct device *dev, void *id)
{
	struct devres *res;

	list_for_each_entry_reverse(res, head_of(dev), list) {
		struct group *group = (struct group *)res;
		struct group *end;

		if (res->release != group_marker || group->closes || (id && group->id != id))
			continue;
		end = marker(dev, group->id, true);
		if (!end)
			return group;
	}
	return NULL;
}

void devres_close_group(struct device *dev, void *id)
{
	struct group *group = open_group(dev, id);

	if (!WARN_ON(!group))
		new_marker(dev, group->id, true, GFP_KERNEL);
}

int devres_release_group(struct device *dev, void *id)
{
	struct group *first = marker(dev, id, false), *last;
	struct list_head *after, *end;

	if (WARN_ON(!first))
		return 0;
	last = marker(dev, first->id, true);
	after = first->node.list.prev;
	end = last ? last->node.list.next : &dev->devres_head;
	release_range(dev, after, end);
	return 0;
}

// ---- actions and memory of a device
struct action {
	void (*run)(void *);
	void *data;
};

static void run_action(struct device *dev, void *data)
{
	struct action *action = data;

	action->run(action->data);
}

int __devm_add_action(struct device *dev, void (*action)(void *), void *data, const char *name)
{
	struct action *entry = __devres_alloc_node(run_action, sizeof(*entry), GFP_KERNEL, 0, name);

	if (!entry)
		return -ENOMEM;
	entry->run = action;
	entry->data = data;
	devres_add(dev, entry);
	return 0;
}

static struct devres *find_action(struct device *dev, void (*action)(void *), void *data)
{
	struct devres *res;

	list_for_each_entry_reverse(res, head_of(dev), list) {
		struct action *entry = (struct action *)res->data;

		if (res->release == run_action && entry->run == action && entry->data == data)
			return res;
	}
	return NULL;
}

int devm_remove_action_nowarn(struct device *dev, void (*action)(void *), void *data)
{
	struct devres *res = find_action(dev, action, data);

	if (!res)
		return -ENOENT;
	list_del(&res->list);
	kfree(res);
	return 0;
}

void devm_release_action(struct device *dev, void (*action)(void *), void *data)
{
	WARN_ON(devm_remove_action_nowarn(dev, action, data));
	action(data);
}

char *devm_kstrdup(struct device *dev, const char *text, gfp_t gfp)
{
	size_t length;
	char *copy;

	if (!text)
		return NULL;
	length = strlen(text) + 1;
	copy = devm_kmalloc(dev, length, gfp);
	if (copy)
		memcpy(copy, text, length);
	return copy;
}

int devres_release(struct device *dev, dr_release_t release, dr_match_t match, void *match_data)
{
	struct devres *res;

	list_for_each_entry_reverse(res, head_of(dev), list)
		if (res->release == release && (!match || match(dev, res->data, match_data))) {
			run_and_free(dev, res);
			return 0;
		}
	return -ENOENT;
}

// ---- interrupts of a device: freed with it, so that no handler stays behind a failed probe
struct managed_irq {
	unsigned int irq;
	void *dev_id;
};

static void irq_release(struct device *dev, void *data)
{
	struct managed_irq *managed = data;

	free_irq(managed->irq, managed->dev_id);
}

static int irq_matches(struct device *dev, void *data, void *wanted)
{
	const struct managed_irq *a = data, *b = wanted;

	return a->irq == b->irq && a->dev_id == b->dev_id;
}

int derp_devm_request_threaded_irq(struct device *dev, unsigned int irq, irq_handler_t handler, irq_handler_t thread_fn,
				   unsigned long flags, const char *name, void *dev_id) __asm__("devm_request_threaded_irq");
int derp_devm_request_threaded_irq(struct device *dev, unsigned int irq, irq_handler_t handler, irq_handler_t thread_fn,
				   unsigned long flags, const char *name, void *dev_id)
{
	struct managed_irq *managed = __devres_alloc_node(irq_release, sizeof(*managed), GFP_KERNEL, 0, "irq");
	int error;

	if (!managed)
		return -ENOMEM;
	error = request_threaded_irq(irq, handler, thread_fn, flags, name ? name : dev_name(dev), dev_id);
	if (error) {
		devres_free(managed);
		return error;
	}
	managed->irq = irq;
	managed->dev_id = dev_id;
	devres_add(dev, managed);
	return 0;
}

void derp_devm_free_irq(struct device *dev, unsigned int irq, void *dev_id) __asm__("devm_free_irq");
void derp_devm_free_irq(struct device *dev, unsigned int irq, void *dev_id)
{
	struct managed_irq wanted = { irq, dev_id };

	WARN_ON(devres_release(dev, irq_release, irq_matches, &wanted));
}
