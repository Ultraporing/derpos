// Between the files of derpkms.
#pragma once
#include <linux/mutex.h>
#include <drm/drm_client.h>

struct lx_kms {
	struct drm_client_dev client;
	struct drm_client_buffer *shown; // the picture on the screens, NULL before the first
	bool ready;
};

extern struct lx_kms lx_kms;
// one change of the screens at a time: showing, flushing and the selftest's flips (all of them sleep)
extern struct mutex lx_kms_lock;
