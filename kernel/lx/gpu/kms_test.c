// `display selftest`: fences and reservations, and page flips of the running KMS device with a fence each.
#include <linux/dma-fence.h>
#include <linux/dma-resv.h>
#include <linux/slab.h>
#include <linux/workqueue.h>
#include <drm/drm_atomic.h>
#include <drm/drm_atomic_uapi.h>
#include <drm/drm_crtc.h>
#include <drm/drm_device.h>
#include <drm/drm_file.h>
#include <drm/drm_fourcc.h>
#include <drm/drm_framebuffer.h>
#include <drm/drm_modeset_lock.h>
#include <drm/drm_plane.h>
#include <drm/drm_vblank.h>
#include "derp.h"
#include "kms.h"

#define FLIPS 4

struct test_fence {
	struct dma_fence base;
	spinlock_t lock;
	struct delayed_work later;
	struct dma_fence_cb callback;
	bool called;
};

static const char *test_name(struct dma_fence *fence)
{
	return "derpos-test";
}

static const struct dma_fence_ops test_ops = { .get_driver_name = test_name, .get_timeline_name = test_name };

static void signal_later(struct work_struct *work)
{
	dma_fence_signal(&container_of(work, struct test_fence, later.work)->base);
}

static void called(struct dma_fence *fence, struct dma_fence_cb *callback)
{
	container_of(callback, struct test_fence, callback)->called = true;
}

static struct test_fence *new_fence(void)
{
	struct test_fence *fence = kzalloc(sizeof(*fence), GFP_KERNEL);

	if (!fence)
		return NULL;
	spin_lock_init(&fence->lock);
	INIT_DELAYED_WORK(&fence->later, signal_later);
	dma_fence_init(&fence->base, &test_ops, &fence->lock, dma_fence_context_alloc(1), 1);
	return fence;
}

// a fence signalled by another thread wakes its waiter and runs its callback
static const char *fence_test(void)
{
	struct test_fence *fence = new_fence();

	if (!fence)
		return "no memory";
	if (dma_fence_add_callback(&fence->base, &fence->callback, called) || dma_fence_is_signaled(&fence->base))
		return "a new fence is signalled";
	schedule_delayed_work(&fence->later, msecs_to_jiffies(30));
	if (dma_fence_wait_timeout(&fence->base, false, HZ) <= 0)
		return "the wait ran out";
	cancel_delayed_work_sync(&fence->later);
	if (!fence->called || !dma_fence_is_signaled(&fence->base))
		return "signalled without its callback";
	dma_fence_put(&fence->base);
	return NULL;
}

// a reservation object waits for the fences added to it
static const char *resv_test(void)
{
	struct test_fence *fence = new_fence();
	struct dma_resv resv;
	const char *wrong = NULL;

	if (!fence)
		return "no memory";
	dma_resv_init(&resv);
	dma_resv_lock(&resv, NULL);
	if (dma_resv_reserve_fences(&resv, 1))
		wrong = "no room for a fence";
	else
		dma_resv_add_fence(&resv, &fence->base, DMA_RESV_USAGE_WRITE);
	dma_resv_unlock(&resv);
	if (!wrong && dma_resv_test_signaled(&resv, DMA_RESV_USAGE_WRITE))
		wrong = "busy object reads as idle";
	schedule_delayed_work(&fence->later, msecs_to_jiffies(30));
	if (!wrong && dma_resv_wait_timeout(&resv, DMA_RESV_USAGE_WRITE, false, HZ) <= 0)
		wrong = "the wait ran out";
	cancel_delayed_work_sync(&fence->later);
	dma_resv_fini(&resv);
	dma_fence_put(&fence->base);
	return wrong;
}

// one atomic commit that shows `fb` on the first plane in use, without waiting; `done` signals when it is shown
static int flip(struct drm_framebuffer *fb, struct dma_fence *done)
{
	struct drm_crtc *crtc = lx_kms.client.modesets[0].crtc;
	struct drm_device *dev = lx_kms.client.dev;
	struct drm_pending_vblank_event *event = kzalloc(sizeof(*event), GFP_KERNEL);
	struct drm_modeset_acquire_ctx context;
	struct drm_atomic_state *state = drm_atomic_state_alloc(dev);
	struct drm_plane_state *plane;
	struct drm_crtc_state *crtc_state;
	struct drm_mode_set *set;
	int error = -ENOMEM;

	// the screen that is on
	mutex_lock(&lx_kms.client.modeset_mutex);
	drm_client_for_each_modeset(set, &lx_kms.client)
		if (set->num_connectors) {
			crtc = set->crtc;
			break;
		}
	mutex_unlock(&lx_kms.client.modeset_mutex);
	if (!event || !state)
		goto out;
	event->base.event = &event->event.base;
	event->event.base.type = DRM_EVENT_FLIP_COMPLETE;
	event->event.base.length = sizeof(event->event.vbl);
	drm_modeset_acquire_init(&context, 0);
	state->acquire_ctx = &context;
retry:
	plane = drm_atomic_get_plane_state(state, crtc->primary);
	crtc_state = IS_ERR(plane) ? ERR_CAST(plane) : drm_atomic_get_crtc_state(state, crtc);
	error = PTR_ERR_OR_ZERO(crtc_state);
	if (!error) {
		drm_atomic_set_fb_for_plane(plane, fb);
		crtc_state->event = event;
		event->base.fence = dma_fence_get(done);
		error = drm_atomic_nonblocking_commit(state);
		if (error) {
			crtc_state->event = NULL;
			dma_fence_put(done);
		} else {
			event = NULL; // the commit frees it once it is shown
		}
	}
	if (error == -EDEADLK) {
		drm_atomic_state_clear(state);
		drm_modeset_backoff(&context);
		goto retry;
	}
	drm_modeset_drop_locks(&context);
	drm_modeset_acquire_fini(&context);
out:
	if (state)
		drm_atomic_state_put(state);
	kfree(event);
	return error;
}

// flips between the picture on screen and a second one, ending on the first
static const char *flip_test(void)
{
	struct drm_client_buffer *second;
	struct drm_framebuffer *first;
	const char *wrong = NULL;
	int n;

	if (!lx_kms.shown)
		return "nothing is shown";
	first = lx_kms.shown->fb;
	second = drm_client_framebuffer_create(&lx_kms.client, first->width, first->height, DRM_FORMAT_XRGB8888);
	if (IS_ERR(second))
		return "no second buffer";
	for (n = 1; n <= FLIPS && !wrong; n++) {
		struct drm_framebuffer *next = n & 1 ? second->fb : first;
		struct test_fence *done = new_fence();

		if (!done)
			wrong = "no memory";
		else if (flip(next, &done->base))
			wrong = "the commit was refused";
		else if (dma_fence_wait_timeout(&done->base, false, HZ) <= 0)
			wrong = "the fence did not signal";
		if (done)
			dma_fence_put(&done->base);
	}
	// the client's commit shows the first again whatever happened, and waits for the flips to be over
	if (drm_client_modeset_commit(&lx_kms.client) && !wrong)
		wrong = "the picture could not be put back";
	drm_client_buffer_delete(second);
	return wrong;
}

static void report(const char *what, const char *wrong)
{
	pr_info("gpu: %s %s%s\n", what, wrong ? "FAILED: " : "ok", wrong ? wrong : "");
}

void lx_kms_selftest(void)
{
	lx_mm_test_enable();
	mutex_lock(&lx_kms_lock);
	report("fences", fence_test());
	report("reservations", resv_test());
	report("page flips", lx_kms.ready ? flip_test() : "no display device");
	mutex_unlock(&lx_kms_lock);
}
