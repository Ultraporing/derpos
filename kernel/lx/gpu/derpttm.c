// A program's mapping of an amdgpu object: DerpOS maps all pages at once and cannot take them back one by one, so the
// object is pinned where it is until the mapping is gone. Pinned through amdgpu_bo_pin, which counts what is pinned:
// a bare ttm_bo_pin would get its books wrong. Loaded after amdgpu.ko.
#include <linux/dma-resv.h>
#include <linux/mm.h>
#include <linux/module.h>
#include "amdgpu.h"
#include "amdgpu_object.h"
#include "gpu.h"

static struct amdgpu_bo *object_of(struct vm_area_struct *vma)
{
	struct ttm_buffer_object *tbo;

	if (!vma->vm_ops || vma->vm_ops->open != ttm_bo_vm_open)
		return NULL;
	tbo = vma->vm_private_data;
	return amdgpu_bo_is_amdgpu_bo(tbo) ? container_of(tbo, struct amdgpu_bo, tbo) : NULL;
}

// Pins the object where it is now. In video memory the card's size is the bound; what is pinned in RAM counts against
// the program's memory limit (`limits program`), which leaves the kernel its share.
static int pin(struct file *file, struct vm_area_struct *vma, void **cookie, unsigned long *account)
{
	struct amdgpu_bo *bo = object_of(vma);
	struct amdgpu_device *adev;
	int error;

	if (!bo)
		return 0;
	adev = amdgpu_ttm_adev(bo->tbo.bdev);
	*account = 0;
	dma_resv_lock(bo->tbo.base.resv, NULL);
	error = bo->tbo.resource ? amdgpu_bo_pin(bo, amdgpu_mem_type_to_domain(bo->tbo.resource->mem_type)) : -EFAULT;
	if (!error) {
		if (bo->tbo.resource->mem_type == TTM_PL_VRAM) {
			// another pin of an object already pinned takes no more memory
			if (bo->tbo.pin_count == 1 &&
			    !lx_pins_fit(atomic64_read(&adev->visible_pin_size), adev->gmc.visible_vram_size))
				error = -ENOMEM;
		} else {
			*account = dk_charge(vma->vm_end - vma->vm_start);
			if (*account == ~0UL)
				error = -ENOMEM;
		}
		if (error)
			amdgpu_bo_unpin(bo);
	}
	dma_resv_unlock(bo->tbo.base.resv);
	return error ? error : 1;
}

static void unpin(struct vm_area_struct *vma, void *cookie, unsigned long account)
{
	struct amdgpu_bo *bo = object_of(vma);

	dma_resv_lock(bo->tbo.base.resv, NULL);
	amdgpu_bo_unpin(bo);
	dma_resv_unlock(bo->tbo.base.resv);
	dk_uncharge(account, vma->vm_end - vma->vm_start);
}

// DerpOS's own picture: amdgpu takes the domain the object was made for, which is one the display can show
static int hold(struct drm_gem_object *object, bool hold)
{
	struct amdgpu_bo *bo = gem_to_amdgpu_bo(object);
	int error = 0;

	dma_resv_lock(object->resv, NULL);
	if (hold)
		error = amdgpu_bo_pin(bo, AMDGPU_GEM_DOMAIN_VRAM | AMDGPU_GEM_DOMAIN_GTT);
	else
		amdgpu_bo_unpin(bo);
	dma_resv_unlock(object->resv);
	return error;
}

static struct lx_pinner pinner = { .driver = "amdgpu", .pin = pin, .unpin = unpin, .hold = hold };

static int __init derpttm_init(void)
{
	lx_add_pinner(&pinner);
	return 0;
}
module_init(derpttm_init);
MODULE_DESCRIPTION("DerpOS: amdgpu objects stay while programs have them mapped");
MODULE_LICENSE("GPL");
