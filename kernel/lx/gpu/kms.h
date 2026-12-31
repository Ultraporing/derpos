// Between the files of derpkms.
#pragma once
#include <drm/drm_client.h>

struct lx_kms {
	struct drm_client_dev client;
	struct drm_client_buffer *shown; // the picture on the screens, NULL before the first
	bool ready;
};

extern struct lx_kms lx_kms;
