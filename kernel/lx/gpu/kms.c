// DerpOS's display through KMS: an in-kernel DRM client, as Linux's console is one. It takes the place of
// drm_client_setup, which a display driver calls once its device is registered; DerpOS then asks for a dumb buffer of
// a size, writes it and reports the rectangles that changed (atomic commits with damage).
#include <linux/err.h>
#include <drm/drm_file.h>
#include <linux/jiffies.h>
#include <linux/slab.h>
#include <drm/clients/drm_client_setup.h>
#include <drm/drm_connector.h>
#include <drm/drm_device.h>
#include <drm/drm_fourcc.h>
#include <drm/drm_framebuffer.h>
#include <drm/drm_modes.h>
#include "derp.h"
#include "gpu.h"
#include "kms.h"
#include <drm/drm_gem.h>

struct lx_kms lx_kms;

// a picture replaced by another size: DerpOS's render thread may still write to it for a moment
#define KEEP_JIFFIES (2 * HZ)
struct retired {
	struct list_head list;
	struct drm_client_buffer *buffer;
	unsigned long since;
};
static LIST_HEAD(retired);

// a picture that is deleted: no longer held where it is (amdgpu)
static void delete(struct drm_client_buffer *buffer)
{
	lx_buffer_hold(buffer->fb->obj[0], false);
	drm_client_buffer_delete(buffer);
}

DEFINE_MUTEX(lx_kms_lock);

// DerpOS's picture again, after a program that had the screen; -EBUSY while one still is the DRM master
static int restore_picture(void)
{
	int error = -ENODEV;

	mutex_lock(&lx_kms_lock);
	if (lx_kms.ready && lx_kms.shown)
		error = drm_client_modeset_commit(&lx_kms.client);
	mutex_unlock(&lx_kms_lock);
	return error;
}

// the last file of the device was closed
static int restore_client(struct drm_client_dev *client, bool force)
{
	return restore_picture();
}

static const struct drm_client_funcs funcs = { .owner = THIS_MODULE, .restore = restore_client };

void lx_kms_restore(void)
{
	restore_picture();
}

void drm_client_setup(struct drm_device *dev, const struct drm_format_info *format)
{
	if (lx_kms.ready || drm_client_init(dev, &lx_kms.client, "derpos", &funcs))
		return;
	drm_client_register(&lx_kms.client);
	lx_kms.ready = true;
}
EXPORT_SYMBOL(drm_client_setup);

// i915 and xe set a client up only through Linux's frame buffer console, which is not built: DerpOS's client attaches
// to the first card node itself that takes a client (a card without displays takes none).
static void attach(void)
{
	unsigned int minor;

	for (minor = 0; minor < 64 && !lx_kms.ready; minor++) {
		long opened = lx_dri_open(minor);
		struct file *file = (struct file *)opened;

		if (IS_ERR_VALUE(opened))
			continue;
		drm_client_setup(((struct drm_file *)file->private_data)->minor->dev, NULL);
		lx_file_put(file);
	}
}

int lx_kms_ready(void)
{
	if (!lx_kms.ready)
		attach();
	return lx_kms.ready;
}

static void retire(struct drm_client_buffer *buffer)
{
	struct retired *old, *next;
	struct retired *entry = buffer ? kmalloc(sizeof(*entry), GFP_KERNEL) : NULL;

	list_for_each_entry_safe(old, next, &retired, list)
		if (time_after(jiffies, old->since + KEEP_JIFFIES)) {
			list_del(&old->list);
			delete(old->buffer);
			kfree(old);
		}
	if (!entry)
		return; // without memory the buffer stays for good
	entry->buffer = buffer;
	entry->since = jiffies;
	list_add_tail(&entry->list, &retired);
}

// the mode of this size for the connector: one it offers, else one computed (CVT)
static struct drm_display_mode *mode_for(struct drm_device *dev, struct drm_connector *connector, unsigned int width,
					 unsigned int height)
{
	struct drm_display_mode *mode;

	list_for_each_entry(mode, &connector->modes, head)
		if (mode->hdisplay == width && mode->vdisplay == height)
			return drm_mode_duplicate(dev, mode);
	return drm_cvt_mode(dev, width, height, 60, false, false, false);
}

// every screen that is on gets a mode of one size and the same picture
static int set_modes(unsigned int width, unsigned int height, struct drm_framebuffer *fb)
{
	struct drm_mode_set *set;
	int screens = 0, error = 0;

	mutex_lock(&lx_kms.client.modeset_mutex);
	drm_client_for_each_modeset(set, &lx_kms.client) {
		struct drm_display_mode *mode;

		if (!set->num_connectors || !set->mode)
			continue;
		mode = mode_for(lx_kms.client.dev, set->connectors[0], width, height);
		if (!mode) {
			error = -ENOMEM;
			break;
		}
		drm_mode_destroy(lx_kms.client.dev, set->mode);
		set->mode = mode;
		set->x = 0;
		set->y = 0;
		set->fb = fb;
		screens++;
	}
	mutex_unlock(&lx_kms.client.modeset_mutex);
	return error ? error : screens ? 0 : -ENODEV;
}

// the size of the first screen that is on
static bool preferred(unsigned int *width, unsigned int *height)
{
	struct drm_mode_set *set;
	bool found = false;

	mutex_lock(&lx_kms.client.modeset_mutex);
	drm_client_for_each_modeset(set, &lx_kms.client)
		if (!found && set->num_connectors && set->mode) {
			*width = set->mode->hdisplay;
			*height = set->mode->vdisplay;
			found = true;
		}
	mutex_unlock(&lx_kms.client.modeset_mutex);
	return found;
}

// after a failed change: the modesets point to the picture on the screens again, not to one that is deleted
static void restore(void)
{
	struct drm_framebuffer *fb = lx_kms.shown ? lx_kms.shown->fb : NULL;

	if (!drm_client_modeset_probe(&lx_kms.client, 0, 0) && fb)
		set_modes(fb->width, fb->height, fb);
}

static int show(unsigned int width, unsigned int height, struct lx_kms_mode *out)
{
	struct drm_client_buffer *buffer;
	struct iosys_map map;
	int error;

	if (!lx_kms.ready)
		return -ENODEV;
	error = drm_client_modeset_probe(&lx_kms.client, 0, 0);
	if (error)
		return error; // the probe leaves no modeset with a picture
	if ((!width || !height) && !preferred(&width, &height)) {
		restore();
		return -ENODEV;
	}
	buffer = drm_client_framebuffer_create(&lx_kms.client, width, height, DRM_FORMAT_XRGB8888);
	if (IS_ERR(buffer)) {
		restore();
		return PTR_ERR(buffer);
	}
	// held where it is before it is mapped: DerpOS writes to this address for as long as the picture lives
	error = lx_buffer_hold(buffer->fb->obj[0], true);
	if (error) {
		restore();
		drm_client_buffer_delete(buffer); // not held: nothing to give back
		return error;
	}
	error = drm_client_buffer_vmap(buffer, &map);
	if (error)
		goto fail;
	memset(map.vaddr, 0, (size_t)buffer->fb->pitches[0] * height);
	error = set_modes(width, height, buffer->fb);
	if (!error)
		error = drm_client_modeset_commit(&lx_kms.client);
	if (error)
		goto fail;
	retire(lx_kms.shown);
	lx_kms.shown = buffer;
	out->pixels = (unsigned long)map.vaddr;
	out->width = width;
	out->height = height;
	out->pitch = buffer->fb->pitches[0];
	return 0;
fail:
	restore();
	delete(buffer);
	return error;
}

int lx_kms_show(unsigned int width, unsigned int height, struct lx_kms_mode *out)
{
	int error;

	mutex_lock(&lx_kms_lock);
	error = show(width, height, out);
	mutex_unlock(&lx_kms_lock);
	return error;
}

static int flush(unsigned int x, unsigned int y, unsigned int width, unsigned int height)
{
	struct drm_framebuffer *fb;
	struct drm_rect rect;

	if (!lx_kms.shown)
		return -ENODEV;
	fb = lx_kms.shown->fb;
	rect.x1 = min(x, fb->width);
	rect.y1 = min(y, fb->height);
	rect.x2 = rect.x1 + min(width, fb->width - rect.x1);
	rect.y2 = rect.y1 + min(height, fb->height - rect.y1);
	if (rect.x1 == rect.x2 || rect.y1 == rect.y2)
		return 0;
	{
		int error = drm_client_framebuffer_flush(lx_kms.shown, &rect);

		// a program is the DRM master: the screen is its, and ours is drawn again when it gives it back
		return error == -EBUSY ? 0 : error;
	}
}

int lx_kms_flush(unsigned int x, unsigned int y, unsigned int width, unsigned int height)
{
	int error;

	mutex_lock(&lx_kms_lock);
	error = flush(x, y, width, height);
	mutex_unlock(&lx_kms_lock);
	return error;
}

int lx_kms_modes(unsigned int *pairs, int capacity)
{
	struct drm_connector_list_iter connectors;
	struct drm_connector *connector;
	struct drm_display_mode *mode;
	int count = 0;

	if (!lx_kms.ready)
		return 0;
	mutex_lock(&lx_kms.client.dev->mode_config.mutex);
	drm_connector_list_iter_begin(lx_kms.client.dev, &connectors);
	drm_client_for_each_connector_iter(connector, &connectors)
		list_for_each_entry(mode, &connector->modes, head) {
			if (count < capacity) {
				pairs[2 * count] = mode->hdisplay;
				pairs[2 * count + 1] = mode->vdisplay;
			}
			count++;
		}
	drm_connector_list_iter_end(&connectors);
	mutex_unlock(&lx_kms.client.dev->mode_config.mutex);
	return min(count, capacity);
}

int lx_kms_screens(unsigned int *triples, int capacity)
{
	struct drm_connector_list_iter connectors;
	struct drm_connector *connector;
	int count = 0;

	if (!lx_kms.ready)
		return 0;
	mutex_lock(&lx_kms.client.dev->mode_config.mutex);
	drm_connector_list_iter_begin(lx_kms.client.dev, &connectors);
	drm_client_for_each_connector_iter(connector, &connectors) {
		struct drm_display_mode *mode = list_first_entry_or_null(&connector->modes, struct drm_display_mode, head);

		if (count == capacity)
			break;
		triples[3 * count] = mode ? mode->hdisplay : 0;
		triples[3 * count + 1] = mode ? mode->vdisplay : 0;
		triples[3 * count + 2] = connector->status == connector_status_connected;
		count++;
	}
	drm_connector_list_iter_end(&connectors);
	mutex_unlock(&lx_kms.client.dev->mode_config.mutex);
	return count;
}

MODULE_DESCRIPTION("DerpOS: the display as an in-kernel DRM client");
MODULE_LICENSE("GPL");
