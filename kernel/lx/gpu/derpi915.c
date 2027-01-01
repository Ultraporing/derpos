// A program's mapping of an i915 object: its pages are pinned until the mapping is gone. i915 takes mappings back
// (unmap_mapping_range), which DerpOS cannot: pinned pages stay where they are, and the mappings through the graphics
// aperture ("GTT" mmap), which is shared by all objects and handed to the next one, are refused. Loaded after i915.ko.
#include <linux/mm.h>
#include <linux/module.h>
#include <drm/drm_device.h>
#include <drm/drm_file.h>
#include <drm/drm_vma_manager.h>
#include "gem/i915_gem_lmem.h"
#include "gem/i915_gem_mman.h"
#include "gem/i915_gem_object.h"
#include "intel_memory_region.h"
#include "gpu.h"

static atomic64_t pinned_visible; // bytes of the card's memory that mappings pin

// the object `i915_gem_mmap` mapped, found the way it found it; *aperture: through the aperture
static struct drm_i915_gem_object *object_of(struct file *file, struct vm_area_struct *vma, bool *aperture)
{
	struct drm_file *client = file->private_data;
	struct drm_device *dev = client->minor->dev;
	struct drm_vma_offset_node *node;
	struct drm_i915_gem_object *object = NULL;

	*aperture = false;
	rcu_read_lock();
	drm_vma_offset_lock_lookup(dev->vma_offset_manager);
	node = drm_vma_offset_lookup_locked(dev->vma_offset_manager, vma->vm_pgoff, vma_pages(vma));
	if (node && !node->driver_private) {
		struct i915_mmap_offset *offset = container_of(node, struct i915_mmap_offset, vma_node);

		object = i915_gem_object_get_rcu(offset->obj);
		*aperture = offset->mmap_type == I915_MMAP_TYPE_GTT;
	} else if (node) {
		object = i915_gem_object_get_rcu(container_of(node, struct drm_i915_gem_object, base.vma_node));
	}
	drm_vma_offset_unlock_lookup(dev->vma_offset_manager);
	rcu_read_unlock();
	return object;
}

static int pin(struct file *file, struct vm_area_struct *vma, void **cookie, unsigned long *account)
{
	struct drm_i915_gem_object *object;
	bool aperture, pinned;
	int error;

	// a dma-buf's mapping is of the object's shmem file, whose pages stay (gem.c)
	if (file->f_op->mmap != i915_gem_mmap)
		return 0;
	object = object_of(file, vma, &aperture);
	if (!object)
		return -EACCES;
	*account = 0;
	error = aperture ? -ENODEV : i915_gem_object_lock(object, NULL);
	if (!error) {
		error = i915_gem_object_pin_pages(object);
		// Where the pages are is settled only now. Pages in system memory were charged when the object was
		// made; in the card's memory the CPU-visible size is the bound (as derpttm.c); anything else (stolen
		// memory) is charged here. `account` keeps which, for `unpin`.
		pinned = !error;
		if (!error && i915_gem_object_is_lmem(object)) {
			if (lx_pin_visible(&pinned_visible, vma->vm_end - vma->vm_start,
					   resource_size(&object->mm.region->io)))
				*account = LX_CARD_MEMORY;
			else
				error = -ENOMEM;
		} else if (!error && !i915_gem_object_is_shmem(object)) {
			*account = dk_charge(vma->vm_end - vma->vm_start);
			if (*account == ~0UL)
				error = -ENOMEM;
		}
		if (error && pinned)
			i915_gem_object_unpin_pages(object);
		i915_gem_object_unlock(object);
	}
	if (error) {
		i915_gem_object_put(object);
		return error;
	}
	*cookie = object;
	return 1;
}

static void unpin(struct vm_area_struct *vma, void *cookie, unsigned long account)
{
	struct drm_i915_gem_object *object = cookie;

	if (account == LX_CARD_MEMORY)
		atomic64_sub(vma->vm_end - vma->vm_start, &pinned_visible);
	else
		dk_uncharge(account, vma->vm_end - vma->vm_start);
	i915_gem_object_unpin_pages(object);
	i915_gem_object_put(object);
}

static struct lx_pinner pinner = { .driver = "i915", .pin = pin, .unpin = unpin };

static int __init derpi915_init(void)
{
	lx_add_pinner(&pinner);
	return 0;
}
module_init(derpi915_init);
MODULE_DESCRIPTION("DerpOS: i915 objects stay while programs have them mapped");
MODULE_LICENSE("GPL");
