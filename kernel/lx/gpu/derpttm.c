// DerpOS's own picture on amdgpu: pinned where it is while it is shown, through amdgpu_bo_pin, which counts what is
// pinned (a bare ttm_bo_pin would get its books wrong). Programs' mappings pin nothing: they are taken back when an
// object moves (mappings.c). Loaded after amdgpu.ko.
#include <linux/dma-resv.h>
#include <linux/module.h>
#include "amdgpu.h"
#include "amdgpu_object.h"
#include "gpu.h"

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

static struct lx_holder holder = { .driver = "amdgpu", .hold = hold };

static int __init derpttm_init(void)
{
	lx_add_holder(&holder);
	return 0;
}
module_init(derpttm_init);
MODULE_DESCRIPTION("DerpOS: the picture on amdgpu stays while it is shown");
MODULE_LICENSE("GPL");
