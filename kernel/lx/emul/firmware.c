// request_firmware (#323): DerpOS hands out only files of its manifest that the user downloaded, checked by hash
// (kernel/src/lx/firmware.rs). Not through <linux/firmware.h>: whether that header declares these functions or
// defines them empty depends on the module's configuration. `struct firmware` is laid out as in it.
#include <linux/device.h>
#include <linux/errno.h>
#include <linux/slab.h>
#include <linux/string.h>

#include <derp.h>
#include "usb_lx.h" // LX_WAITING: the others run while the disk is read

struct lx_firmware {
	size_t size;
	const u8 *data;
	void *priv;
};

int request_firmware(const struct lx_firmware **out, const char *name, struct device *device);
int firmware_request_nowarn(const struct lx_firmware **out, const char *name, struct device *device);
int request_firmware_direct(const struct lx_firmware **out, const char *name, struct device *device);
void release_firmware(const struct lx_firmware *fw);

int request_firmware(const struct lx_firmware **out, const char *name, struct device *device)
{
	unsigned long length = strlen(name);
	unsigned long size = dk_firmware_size(name, length);
	struct lx_firmware *fw;
	void *data;

	*out = NULL;
	if (!size)
		return -ENOENT;
	fw = kzalloc(sizeof(*fw), GFP_KERNEL);
	data = dk_alloc(size, 16);
	if (!fw || !data) {
		kfree(fw);
		dk_free(data);
		return -ENOMEM;
	}
	if (LX_WAITING(dk_firmware_read(name, length, data, size))) {
		kfree(fw);
		dk_free(data);
		return -ENOENT;
	}
	fw->size = size;
	fw->data = data;
	*out = fw;
	return 0;
}

int firmware_request_nowarn(const struct lx_firmware **out, const char *name, struct device *device)
{
	return request_firmware(out, name, device);
}

int request_firmware_direct(const struct lx_firmware **out, const char *name, struct device *device)
{
	return request_firmware(out, name, device);
}

void release_firmware(const struct lx_firmware *fw)
{
	if (!fw)
		return;
	dk_free((void *)fw->data);
	kfree(fw);
}
