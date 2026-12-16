// USB core, second part: URB anchors, endpoint lookup, and power management, which does not exist here.
#include <linux/module.h>
#include <linux/usb.h>
#include <linux/list.h>

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- anchors: the URBs a driver has in flight. usb.c takes one off before it completes.
void usb_anchor_urb(struct urb *urb, struct usb_anchor *anchor)
{
	usb_get_urb(urb);
	list_add_tail(&urb->anchor_list, &anchor->urb_list);
	urb->anchor = anchor;
}

void usb_unanchor_urb(struct urb *urb)
{
	if (!urb || !urb->anchor)
		return;
	list_del(&urb->anchor_list);
	urb->anchor = NULL;
	usb_free_urb(urb);
}

void usb_scuttle_anchored_urbs(struct usb_anchor *anchor)
{
	while (!list_empty(&anchor->urb_list))
		usb_unanchor_urb(list_first_entry(&anchor->urb_list, struct urb, anchor_list));
}

struct usb_device *usb_get_dev(struct usb_device *dev) { return dev; }
void usb_put_dev(struct usb_device *dev) { }

int usb_find_common_endpoints(struct usb_host_interface *alt, struct usb_endpoint_descriptor **bulk_in,
			      struct usb_endpoint_descriptor **bulk_out, struct usb_endpoint_descriptor **int_in,
			      struct usb_endpoint_descriptor **int_out)
{
	struct usb_endpoint_descriptor **wanted[] = { bulk_in, bulk_out, int_in, int_out };

	for (int i = 0; i < ARRAY_SIZE(wanted); i++)
		if (wanted[i])
			*wanted[i] = NULL;
	for (int e = 0; e < alt->desc.bNumEndpoints; e++) {
		struct usb_endpoint_descriptor *d = &alt->endpoint[e].desc;
		int kind = usb_endpoint_xfer_bulk(d) ? 0 : usb_endpoint_xfer_int(d) ? 2 : -1;

		if (kind < 0)
			continue;
		kind += !usb_endpoint_dir_in(d);
		if (wanted[kind] && !*wanted[kind])
			*wanted[kind] = d;
	}
	for (int i = 0; i < ARRAY_SIZE(wanted); i++)
		if (wanted[i] && !*wanted[i])
			return -ENXIO;
	return 0;
}

// ---- nothing suspends, so there is nothing to wake or to hold awake
LX(int, usb_autopm_get_interface, (struct usb_interface *intf)) { return 0; }
LX(int, usb_autopm_get_interface_async, (struct usb_interface *intf)) { return 0; }
LX(void, usb_autopm_get_interface_no_resume, (struct usb_interface *intf)) { }
LX(void, usb_autopm_put_interface, (struct usb_interface *intf)) { }
LX(void, usb_autopm_put_interface_async, (struct usb_interface *intf)) { }
LX(void, usb_autopm_put_interface_no_suspend, (struct usb_interface *intf)) { }
LX(void, usb_enable_lpm, (struct usb_device *dev)) { }
// a driver for the whole device only picks its configuration: the one DerpOS set stays
LX(int, usb_register_device_driver, (void *driver, struct module *owner)) { return 0; }
LX(void, usb_deregister_device_driver, (void *driver)) { }
