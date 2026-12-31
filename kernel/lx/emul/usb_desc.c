// What a USB device says about itself, turned into Linux's structures. The descriptors are hostile input: only whole
// descriptors inside the bytes the device really sent are used, and counts come from what was found, not from what
// the device claims. The drivers rely on the Linux core to have done that.
#include <linux/usb/cdc.h>
#include <linux/unaligned.h>
#include "usb_lx.h"

// the next descriptor at `pos`, if it lies wholly in front of `end`
#define each_descriptor(pos, at, raw, end) \
	for (int pos = (at); pos + 2 <= (end) && (raw)[pos] >= 2 && pos + (raw)[pos] <= (end); pos += (raw)[pos])

static bool is_interface(const unsigned char *d)
{
	return d[1] == USB_DT_INTERFACE && d[0] >= USB_DT_INTERFACE_SIZE && d[2] < USB_MAXINTERFACES;
}

// an endpoint drivers can use: not the control pipe, and with a packet size (they divide by it)
static bool is_endpoint(const unsigned char *d)
{
	return d[0] >= USB_DT_ENDPOINT_SIZE && (d[2] & USB_ENDPOINT_NUMBER_MASK) && (get_unaligned_le16(d + 4) & 0x7ff);
}

void lx_usb_build(struct lxdev *ld, struct usb_host_config *config)
{
	const unsigned char *raw = ld->raw;
	int at = raw[0], end = min_t(int, ld->raw_length, get_unaligned_le16(raw + 2));
	struct usb_host_interface *alt = NULL;
	int nalt[USB_MAXINTERFACES] = { 0 }, room = 0, interfaces = 0;
	// the length of the class specific descriptors behind the current interface or endpoint
	int *extralen = NULL;

	// count the alternate settings of each interface first
	each_descriptor(pos, at, raw, end)
		if (is_interface(raw + pos))
			nalt[raw[pos + 2]]++;
	each_descriptor(pos, at, raw, end) {
		const unsigned char *d = raw + pos;

		if (d[1] == USB_DT_INTERFACE) {
			struct usb_interface *intf;

			alt = NULL;
			extralen = NULL;
			if (!is_interface(d))
				continue;
			intf = config->interface[d[2]];
			if (!intf) {
				intf = kzalloc(sizeof(*intf), GFP_KERNEL);
				if (!intf)
					continue;
				intf->altsetting = kcalloc(nalt[d[2]], sizeof(*alt), GFP_KERNEL);
				if (!intf->altsetting) {
					kfree(intf);
					continue;
				}
				intf->cur_altsetting = intf->altsetting;
				intf->dev.parent = &ld->udev->dev;
				mutex_init(&intf->dev.mutex);
				config->interface[d[2]] = intf;
			}
			alt = &intf->altsetting[intf->num_altsetting++];
			memcpy(&alt->desc, d, USB_DT_INTERFACE_SIZE);
			room = alt->desc.bNumEndpoints;
			alt->desc.bNumEndpoints = 0;
			alt->endpoint = room ? kcalloc(room, sizeof(*alt->endpoint), GFP_KERNEL) : NULL;
			if (!alt->endpoint)
				room = 0;
			alt->extra = (unsigned char *)d + d[0];
			extralen = &alt->extralen;
		} else if (d[1] == USB_DT_ENDPOINT) {
			struct usb_host_endpoint *ep;

			extralen = NULL;
			if (!alt || alt->desc.bNumEndpoints >= room || !is_endpoint(d))
				continue;
			ep = &alt->endpoint[alt->desc.bNumEndpoints++];
			memcpy(&ep->desc, d, USB_DT_ENDPOINT_SIZE);
			ep->extra = (unsigned char *)d + d[0];
			extralen = &ep->extralen;
		} else if (extralen) {
			*extralen += d[0];
		}
	}
	// drivers index the interfaces up to this count
	while (interfaces < USB_MAXINTERFACES && config->interface[interfaces])
		interfaces++;
	config->desc.bNumInterfaces = interfaces;
}

void lx_usb_select_endpoints(struct lxdev *ld, struct usb_host_interface *alt)
{
	for (int i = 0; i < alt->desc.bNumEndpoints; i++) {
		struct usb_host_endpoint *ep = &alt->endpoint[i];
		int number = usb_endpoint_num(&ep->desc);

		if (usb_endpoint_dir_in(&ep->desc))
			ld->udev->ep_in[number] = ep;
		else
			ld->udev->ep_out[number] = ep;
	}
}

static int wants_ethernet(const unsigned char *config, int length)
{
	each_descriptor(pos, 0, config, length)
		if (config[pos + 1] == USB_DT_INTERFACE && config[pos] >= USB_DT_INTERFACE_SIZE && config[pos + 5] == 2 &&
		    config[pos + 6] == 6)
			return 1;
	return 0;
}

// QEMU's usb-net and many adapters offer RNDIS first and CDC ECM in a later configuration: take the ECM one
void lx_usb_choose_configuration(int index, struct lxdev *ld)
{
	int configs = ld->udev->descriptor.bNumConfigurations;

	if (configs < 2 || wants_ethernet(ld->raw, ld->raw_length))
		return;
	for (int n = 1; n < min(configs, 8); n++) {
		unsigned char head[9], *other;
		int total, got;

		got = lx_usb_control(index, 0x80, USB_REQ_GET_DESCRIPTOR, USB_DT_CONFIG << 8 | n, 0, head, 9);
		if (got < 9)
			return;
		total = clamp_t(int, get_unaligned_le16(head + 2), 9, CONFIG_MAX);
		other = kzalloc(total, GFP_KERNEL);
		if (!other)
			return;
		got = lx_usb_control(index, 0x80, USB_REQ_GET_DESCRIPTOR, USB_DT_CONFIG << 8 | n, 0, other, total);
		if (got < 9 || !wants_ethernet(other, got) || LX_WAITING(dk_usb_set_config(index, other, got)) != 0) {
			kfree(other);
			continue;
		}
		kfree(ld->raw);
		ld->raw = other;
		ld->raw_length = got;
		return;
	}
}
