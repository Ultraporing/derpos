// A program's mapping of an xe object, and DerpOS's own picture: the object is pinned where it is until the mapping is
// gone (as derpttm.c for amdgpu). What is pinned counts against the program's memory limit. Loaded after xe.ko.
#include <linux/mm.h>
#include <linux/module.h>
#include <drm/drm_device.h>
#include <drm/drm_drv.h>
#include <drm/ttm/ttm_bo.h>
#include "xe_bo.h"
#include "xe_ttm_vram_mgr_types.h"
#include "gpu.h"

static atomic64_t pinned_visible; // bytes of the card's memory that mappings pin

static struct xe_bo *object_of(struct vm_area_struct *vma)
{
	struct ttm_buffer_object *tbo;

	if (!vma->vm_ops || vma->vm_ops->open != ttm_bo_vm_open)
		return NULL;
	tbo = vma->vm_private_data;
	return xe_bo_is_xe_bo(tbo) ? ttm_to_xe_bo(tbo) : NULL;
}

static int keep(struct xe_bo *bo)
{
	int error = xe_bo_lock(bo, false);

	if (error)
		return error;
	error = xe_bo_pin_external(bo, false, NULL);
	xe_bo_unlock(bo);
	return error;
}

static void release(struct xe_bo *bo)
{
	xe_bo_lock(bo, false);
	xe_bo_unpin_external(bo);
	xe_bo_unlock(bo);
}

// the object's size counts against the card's CPU-visible memory while it is in video memory
static bool in_vram(struct xe_bo *bo)
{
	return bo->ttm.resource && mem_type_is_vram(bo->ttm.resource->mem_type);
}

static u64 visible_size(struct xe_bo *bo)
{
	struct ttm_resource_manager *manager = ttm_manager_type(bo->ttm.bdev, bo->ttm.resource->mem_type);

	return container_of(manager, struct xe_ttm_vram_mgr, manager)->visible_size;
}

static int pin(struct file *file, struct vm_area_struct *vma, void **cookie, unsigned long *account)
{
	struct xe_bo *bo = object_of(vma);
	int error;

	if (!bo)
		return 0;
	error = keep(bo);
	if (error)
		return error;
	*account = 0;
	if (in_vram(bo)) {
		if (lx_pin_visible(&pinned_visible, vma->vm_end - vma->vm_start, visible_size(bo)))
			*account = LX_CARD_MEMORY; // kept for `unpin`, wherever the object says it is then
		else
			error = -ENOMEM;
	} else {
		*account = dk_charge(vma->vm_end - vma->vm_start);
		if (*account == ~0UL)
			error = -ENOMEM;
	}
	if (error) {
		release(bo);
		return error;
	}
	*cookie = bo;
	return 1;
}

static void unpin(struct vm_area_struct *vma, void *cookie, unsigned long account)
{
	if (account == LX_CARD_MEMORY)
		atomic64_sub(vma->vm_end - vma->vm_start, &pinned_visible);
	else
		dk_uncharge(account, vma->vm_end - vma->vm_start);
	release(cookie);
}

static int hold(struct drm_gem_object *object, bool hold)
{
	struct xe_bo *bo = gem_to_xe_bo(object);

	if (hold)
		return keep(bo);
	release(bo);
	return 0;
}

static struct lx_pinner pinner = { .driver = "xe", .pin = pin, .unpin = unpin, .hold = hold };

static int __init derpxe_init(void)
{
	lx_add_pinner(&pinner);
	return 0;
}
module_init(derpxe_init);
MODULE_DESCRIPTION("DerpOS: xe objects stay while programs have them mapped");
MODULE_LICENSE("GPL");
