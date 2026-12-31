// A program's mapping of a TTM object (amdgpu): DerpOS maps all pages at once and cannot take them back one by one, so
// the object is pinned where it is until the mapping is gone. Loaded after ttm.ko.
#include <linux/dma-resv.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <drm/ttm/ttm_bo.h>
#include "gpu.h"

static struct ttm_buffer_object *object_of(struct vm_area_struct *vma)
{
	return vma->vm_ops && vma->vm_ops->open == ttm_bo_vm_open ? vma->vm_private_data : NULL;
}

static bool pin(struct vm_area_struct *vma)
{
	struct ttm_buffer_object *bo = object_of(vma);

	if (!bo)
		return false;
	dma_resv_lock(bo->base.resv, NULL);
	ttm_bo_pin(bo);
	dma_resv_unlock(bo->base.resv);
	return true;
}

static void unpin(struct vm_area_struct *vma)
{
	struct ttm_buffer_object *bo = object_of(vma);

	dma_resv_lock(bo->base.resv, NULL);
	ttm_bo_unpin(bo);
	dma_resv_unlock(bo->base.resv);
}

// every object of the in-kernel client is a TTM object here
static void hold(struct drm_gem_object *object, bool hold)
{
	struct ttm_buffer_object *bo = container_of(object, struct ttm_buffer_object, base);

	dma_resv_lock(object->resv, NULL);
	if (hold)
		ttm_bo_pin(bo);
	else
		ttm_bo_unpin(bo);
	dma_resv_unlock(object->resv);
}

static int __init derpttm_init(void)
{
	lx_set_pinner(pin, unpin, hold);
	return 0;
}
module_init(derpttm_init);
MODULE_DESCRIPTION("DerpOS: TTM objects stay while programs have them mapped");
MODULE_LICENSE("GPL");
