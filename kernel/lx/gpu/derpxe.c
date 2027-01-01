// DerpOS's own picture on xe: pinned where it is while it is shown (as derpttm.c for amdgpu). Loaded after xe.ko.
#include <linux/module.h>
#include <drm/drm_device.h>
#include <drm/drm_drv.h>
#include <drm/ttm/ttm_bo.h>
#include "xe_bo.h"
#include "gpu.h"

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

static int hold(struct drm_gem_object *object, bool hold)
{
	struct xe_bo *bo = gem_to_xe_bo(object);

	if (hold)
		return keep(bo);
	release(bo);
	return 0;
}

static struct lx_holder holder = { .driver = "xe", .hold = hold };

static int __init derpxe_init(void)
{
	lx_add_holder(&holder);
	return 0;
}
module_init(derpxe_init);
MODULE_DESCRIPTION("DerpOS: the picture on xe stays while it is shown");
MODULE_LICENSE("GPL");
