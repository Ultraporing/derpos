// A small USB core for Linux drivers: the devices DerpOS lists become struct usb_device with their interfaces and
// endpoints (taken from the descriptors), drivers registered with usb_register_driver are probed for the interfaces
// they match, and URBs go to the endpoints one at a time through DerpOS's transfers. Completions run from lx_run.
#include <linux/module.h>
#include <linux/usb.h>
#include <linux/slab.h>
#include <linux/kref.h>
#include <linux/list.h>
#include <linux/delay.h>
#include <linux/usb/cdc.h>
#include <linux/unaligned.h>
#include "derp.h"

#define DEVICES 16
#define BOUNCE 16384
#define IN_PROGRESS (-115)

struct lxurb {
	struct list_head queue;
	bool started;
	bool cancelled;
	struct urb urb;			// last: the iso packets follow
};

struct endpoint {
	int index;			// device
	unsigned int address;
	struct list_head urbs;
	bool busy;			// a transfer of DerpOS is going
	bool orphan;			// ... but its URB was cancelled
	struct lxurb *active;
	unsigned char *bounce;
};

struct lxdev {
	struct usb_device *udev;
	unsigned char *raw;
	int raw_length;
	struct endpoint endpoints[32];
	int used;
};

static struct lxdev devices[DEVICES];
static struct usb_driver *drivers[8];
static struct usb_bus bus = { .bus_name = "derpos-xhci" };

static unsigned char *bounce_buffer(void)
{
	return dk_alloc(BOUNCE, BOUNCE);
}

// ---- building the device from its descriptors
static struct usb_host_endpoint *make_endpoint(const unsigned char *at, int length)
{
	struct usb_host_endpoint *ep = kzalloc(sizeof(*ep), GFP_KERNEL);

	if (ep)
		memcpy(&ep->desc, at, min_t(int, length, USB_DT_ENDPOINT_SIZE));
	return ep;
}

static void build_interfaces(struct lxdev *ld, struct usb_host_config *config)
{
	const unsigned char *raw = ld->raw;
	int at = raw[0], end = min_t(int, ld->raw_length, get_unaligned_le16(raw + 2));
	struct usb_interface *intf = NULL;
	struct usb_host_interface *alt = NULL;
	int endpoints = 0, nalt[USB_MAXINTERFACES] = { 0 };

	// count the alternate settings of each interface first
	for (int pos = at; pos + 2 <= end && raw[pos] >= 2; pos += raw[pos])
		if (raw[pos + 1] == USB_DT_INTERFACE && raw[pos + 2] < USB_MAXINTERFACES)
			nalt[raw[pos + 2]]++;
	for (int pos = at; pos + 2 <= end && raw[pos] >= 2 && pos + raw[pos] <= end; pos += raw[pos]) {
		const unsigned char *d = raw + pos;

		switch (d[1]) {
		case USB_DT_INTERFACE:
			if (d[2] >= USB_MAXINTERFACES)
				continue;
			intf = config->interface[d[2]];
			if (!intf) {
				intf = kzalloc(sizeof(*intf), GFP_KERNEL);
				intf->altsetting = kcalloc(nalt[d[2]], sizeof(*alt), GFP_KERNEL);
				intf->dev.parent = &ld->udev->dev;
				config->interface[d[2]] = intf;
			}
			alt = &intf->altsetting[intf->num_altsetting++];
			memcpy(&alt->desc, d, min_t(int, d[0], USB_DT_INTERFACE_SIZE));
			alt->extra = (unsigned char *)d + d[0];
			alt->extralen = 0;
			alt->endpoint = alt->desc.bNumEndpoints ?
				kcalloc(alt->desc.bNumEndpoints, sizeof(*alt->endpoint), GFP_KERNEL) : NULL;
			endpoints = 0;
			intf->cur_altsetting = intf->altsetting;
			break;
		case USB_DT_ENDPOINT:
			if (alt && endpoints < alt->desc.bNumEndpoints) {
				struct usb_host_endpoint *ep = make_endpoint(d, d[0]);

				alt->endpoint[endpoints] = *ep;
				kfree(ep);
				alt->endpoint[endpoints].extra = (unsigned char *)d + d[0];
				alt->endpoint[endpoints].extralen = 0;
				endpoints++;
			}
			break;
		default:
			// class specific descriptors belong to the last endpoint or, before any, to the interface
			if (alt && endpoints > 0)
				alt->endpoint[endpoints - 1].extralen += d[0];
			else if (alt)
				alt->extralen += d[0];
		}
	}
	config->desc.bNumInterfaces = raw[4];
}

static void select_endpoints(struct lxdev *ld, struct usb_host_interface *alt)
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
	for (int pos = 0; pos + 9 <= length && config[pos] >= 2; pos += config[pos])
		if (config[pos + 1] == USB_DT_INTERFACE && config[pos + 5] == 2 && config[pos + 6] == 6)
			return 1;
	return 0;
}

// QEMU's usb-net and many adapters offer RNDIS first and CDC ECM in a later configuration: take the ECM one
static void choose_configuration(int index, struct lxdev *ld)
{
	unsigned char *raw = ld->raw;
	int configs = ld->udev->descriptor.bNumConfigurations;


	if (configs < 2 || wants_ethernet(raw, ld->raw_length))
		return;
	for (int n = 1; n < configs; n++) {
		unsigned char head[9];
		int total;
		unsigned char *other;

		int got = lx_usb_control(index, 0x80, USB_REQ_GET_DESCRIPTOR, USB_DT_CONFIG << 8 | n, 0, head, 9), got2;

		if (got < 9)
			return;
		total = min_t(int, get_unaligned_le16(head + 2), 2048);
		other = kzalloc(total, GFP_KERNEL);
		got2 = lx_usb_control(index, 0x80, USB_REQ_GET_DESCRIPTOR, USB_DT_CONFIG << 8 | n, 0, other, total);
		if (got2 < 9 || !wants_ethernet(other, total)) {
			kfree(other);
			continue;
		}
		if (dk_usb_set_config(index, other, total) == 0) {
			kfree(ld->raw);
			ld->raw = other;
			ld->raw_length = total;
		} else {
			kfree(other);
		}
		return;
	}
}

static struct lxdev *find_device(int index)
{
	for (int i = 0; i < DEVICES; i++)
		if (devices[i].used && devices[i].udev->devnum == index + 1)
			return &devices[i];
	return NULL;
}

static void probe_interface(struct usb_interface *intf);

static void add_device(int index)
{
	struct lxdev *ld = NULL;
	struct usb_device *udev;
	struct usb_host_config *config;
	unsigned char descriptor[18], *config_copy;
	int speed, length;

	for (int i = 0; i < DEVICES && !ld; i++)
		if (!devices[i].used)
			ld = &devices[i];
	if (!ld)
		return;
	config_copy = kzalloc(2048, GFP_KERNEL);
	length = dk_usb_info(index, descriptor, config_copy, 2048, &speed);
	if (length < 9) {
		kfree(config_copy);
		return;
	}
	udev = kzalloc(sizeof(*udev), GFP_KERNEL);
	config = kzalloc(sizeof(*config), GFP_KERNEL);
	memset(ld, 0, sizeof(*ld));
	ld->udev = udev;
	ld->raw = config_copy;
	ld->raw_length = length;
	memcpy(&udev->descriptor, descriptor, sizeof(descriptor));
	udev->devnum = index + 1;
	udev->bus = &bus;
	udev->speed = speed == 1 ? USB_SPEED_FULL : speed == 2 ? USB_SPEED_LOW : speed == 3 ? USB_SPEED_HIGH :
		      speed >= 5 ? USB_SPEED_SUPER_PLUS : USB_SPEED_SUPER;
	udev->state = USB_STATE_CONFIGURED;
	snprintf(udev->devpath, sizeof(udev->devpath), "%d", index + 1);
	udev->dev.init_name = "usb";
	choose_configuration(index, ld);
	memcpy(&config->desc, ld->raw, USB_DT_CONFIG_SIZE);
	udev->config = udev->actconfig = config;
	build_interfaces(ld, config);
	ld->used = 1;
	for (int i = 0; i < ARRAY_SIZE(ld->endpoints); i++) {
		INIT_LIST_HEAD(&ld->endpoints[i].urbs);
		ld->endpoints[i].index = index;
	}
	for (int n = 0; n < USB_MAXINTERFACES; n++)
		if (config->interface[n]) {
			select_endpoints(ld, config->interface[n]->cur_altsetting);
			config->interface[n]->dev.parent = &udev->dev;
		}
	for (int n = 0; n < USB_MAXINTERFACES; n++)
		if (config->interface[n]) {
			struct usb_interface *intf = config->interface[n];

			dk_usb_select(index, n, 0);
			probe_interface(intf);
		}
}

// ---- matching and probing
const struct usb_device_id *lx_usb_match(struct usb_interface *intf, const struct usb_device_id *id)
{
	struct usb_device *udev = interface_to_usbdev(intf);
	struct usb_interface_descriptor *d = &intf->cur_altsetting->desc;

	for (; id->match_flags; id++) {
		u16 flags = id->match_flags;

		if ((flags & USB_DEVICE_ID_MATCH_VENDOR) && id->idVendor != le16_to_cpu(udev->descriptor.idVendor))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_PRODUCT) && id->idProduct != le16_to_cpu(udev->descriptor.idProduct))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_LO) && id->bcdDevice_lo > le16_to_cpu(udev->descriptor.bcdDevice))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_HI) && id->bcdDevice_hi < le16_to_cpu(udev->descriptor.bcdDevice))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_CLASS) && id->bDeviceClass != udev->descriptor.bDeviceClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_SUBCLASS) && id->bDeviceSubClass != udev->descriptor.bDeviceSubClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_PROTOCOL) && id->bDeviceProtocol != udev->descriptor.bDeviceProtocol)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_CLASS) && id->bInterfaceClass != d->bInterfaceClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_SUBCLASS) && id->bInterfaceSubClass != d->bInterfaceSubClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_PROTOCOL) && id->bInterfaceProtocol != d->bInterfaceProtocol)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_NUMBER) && id->bInterfaceNumber != d->bInterfaceNumber)
			continue;
		return id;
	}
	return NULL;
}

static void probe_interface(struct usb_interface *intf)
{
	if (intf->dev.driver)
		return;
	for (int i = 0; i < ARRAY_SIZE(drivers); i++) {
		const struct usb_device_id *id;

		if (!drivers[i] || !drivers[i]->probe || !drivers[i]->id_table)
			continue;
		id = lx_usb_match(intf, drivers[i]->id_table);
		if (!id)
			continue;
		intf->dev.driver = &drivers[i]->driver;
		{
			int probed = drivers[i]->probe(intf, id);

			if (probed == 0)
				return;
		}
		intf->dev.driver = NULL;
	}
}

void lx_usb_builtin(void);

void lx_usb_scan(void)
{
	lx_usb_builtin();
	for (int i = 0; i < DEVICES; i++) {
		struct usb_device *udev = devices[i].used ? devices[i].udev : NULL;

		for (int n = 0; udev && n < USB_MAXINTERFACES; n++)
			if (udev->actconfig->interface[n])
				probe_interface(udev->actconfig->interface[n]);
	}
	for (int index = 0; index < 64; index++)
		if (!find_device(index))
			add_device(index);
}

int usb_register_driver(struct usb_driver *driver, struct module *owner, const char *mod_name)
{
	for (int i = 0; i < ARRAY_SIZE(drivers); i++)
		if (!drivers[i]) {
			drivers[i] = driver;
			driver->driver.name = driver->name;
			lx_usb_scan();
			return 0;
		}
	return -ENOMEM;
}

void usb_deregister(struct usb_driver *driver)
{
	for (int i = 0; i < ARRAY_SIZE(drivers); i++)
		if (drivers[i] == driver)
			drivers[i] = NULL;
}

int usb_driver_claim_interface(struct usb_driver *driver, struct usb_interface *iface, void *data)
{
	if (iface->dev.driver)
		return -EBUSY;
	iface->dev.driver = &driver->driver;
	dev_set_drvdata(&iface->dev, data);
	return 0;
}

void usb_driver_release_interface(struct usb_driver *driver, struct usb_interface *iface)
{
	iface->dev.driver = NULL;
	dev_set_drvdata(&iface->dev, NULL);
}

struct usb_interface *usb_ifnum_to_if(const struct usb_device *dev, unsigned int ifnum)
{
	return ifnum < USB_MAXINTERFACES ? dev->actconfig->interface[ifnum] : NULL;
}

// ---- control transfers, interfaces
int usb_control_msg(struct usb_device *dev, unsigned int pipe, __u8 request, __u8 requesttype, __u16 value,
		    __u16 index, void *data, __u16 size, int timeout)
{
	unsigned char *buffer = bounce_buffer();
	int result;

	if (!buffer || size > 4096) {
		dk_free(buffer);
		return -ENOMEM;
	}
	if (!(requesttype & USB_DIR_IN))
		memcpy(buffer, data, size);
	result = lx_usb_control(dev->devnum - 1, requesttype, request, value, index, buffer, size);
	if (result > 0 && (requesttype & USB_DIR_IN))
		memcpy(data, buffer, result);
	dk_free(buffer);
	return result;
}

int usb_set_interface(struct usb_device *dev, int interface, int alternate)
{
	struct usb_interface *intf = usb_ifnum_to_if(dev, interface);
	int error;

	if (!intf)
		return -EINVAL;
	for (int i = 0; i < intf->num_altsetting; i++)
		if (intf->altsetting[i].desc.bAlternateSetting == alternate) {
			error = dk_usb_select(dev->devnum - 1, interface, alternate);
			if (error)
				return error;
			intf->cur_altsetting = &intf->altsetting[i];
			select_endpoints(find_device(dev->devnum - 1), &intf->altsetting[i]);
			return 0;
		}
	return -EINVAL;
}

int usb_clear_halt(struct usb_device *dev, int pipe)
{
	int endpoint = usb_pipeendpoint(pipe) | (usb_pipein(pipe) ? USB_DIR_IN : 0);

	return usb_control_msg(dev, usb_sndctrlpipe(dev, 0), USB_REQ_CLEAR_FEATURE, USB_RECIP_ENDPOINT,
			       USB_ENDPOINT_HALT, endpoint, NULL, 0, 1000) < 0 ? -EPIPE : 0;
}

// ---- URBs
struct urb *usb_alloc_urb(int iso_packets, gfp_t flags)
{
	struct lxurb *u = kzalloc(sizeof(*u) + iso_packets * sizeof(struct usb_iso_packet_descriptor), flags);

	if (!u)
		return NULL;
	kref_init(&u->urb.kref);
	INIT_LIST_HEAD(&u->queue);
	INIT_LIST_HEAD(&u->urb.urb_list);
	return &u->urb;
}

static void free_urb(struct kref *kref)
{
	kfree(container_of(container_of(kref, struct urb, kref), struct lxurb, urb));
}

void usb_free_urb(struct urb *urb)
{
	if (urb)
		kref_put(&urb->kref, free_urb);
}

struct urb *usb_get_urb(struct urb *urb)
{
	if (urb)
		kref_get(&urb->kref);
	return urb;
}

static struct endpoint *endpoint_of(struct urb *urb)
{
	struct lxdev *ld = find_device(urb->dev->devnum - 1);
	unsigned int address = usb_pipeendpoint(urb->pipe) | (usb_pipein(urb->pipe) ? USB_DIR_IN : 0);

	if (!ld)
		return NULL;
	return &ld->endpoints[(address & 15) + (address & USB_DIR_IN ? 16 : 0)];
}

int usb_submit_urb(struct urb *urb, gfp_t mem_flags)
{
	struct lxurb *u = container_of(urb, struct lxurb, urb);
	struct endpoint *ep = endpoint_of(urb);

	if (!ep)
		return -ENODEV;
	if (usb_pipetype(urb->pipe) == PIPE_ISOCHRONOUS)
		return -ENOSYS;
	if (!list_empty(&u->queue))
		return -EBUSY;
	ep->address = usb_pipeendpoint(urb->pipe) | (usb_pipein(urb->pipe) ? USB_DIR_IN : 0);
	urb->status = -EINPROGRESS;
	urb->actual_length = 0;
	u->started = false;
	u->cancelled = false;
	usb_get_urb(urb);
	list_add_tail(&u->queue, &ep->urbs);
	return 0;
}

static void finish(struct endpoint *ep, struct lxurb *u, int status)
{
	struct urb *urb = &u->urb;

	list_del_init(&u->queue);
	urb->status = status;
	usb_unanchor_urb(urb);
	if (urb->complete)
		urb->complete(urb);
	usb_free_urb(urb);
}

int usb_unlink_urb(struct urb *urb)
{
	struct lxurb *u = container_of(urb, struct lxurb, urb);
	struct endpoint *ep = endpoint_of(urb);

	if (!ep || list_empty(&u->queue))
		return -EINPROGRESS;
	if (u->started) {
		// the transfer cannot be taken back: its result is dropped when it ends
		u->cancelled = true;
		ep->orphan = true;
		urb->status = -ECONNRESET;
		list_del_init(&u->queue);
		ep->active = NULL;
		usb_unanchor_urb(urb);
		if (urb->complete)
			urb->complete(urb);
		usb_free_urb(urb);
	} else {
		finish(ep, u, -ECONNRESET);
	}
	return -EINPROGRESS;
}

void usb_kill_urb(struct urb *urb)
{
	usb_unlink_urb(urb);
}

static void run_endpoint(struct endpoint *ep)
{
	struct lxurb *u;
	int status;

	if (ep->busy && !ep->bounce)
		return;
	if (ep->busy) {
		status = dk_usb_poll(ep->index, ep->address);
		if (status == IN_PROGRESS)
			return;
		ep->busy = false;
		if (ep->orphan) {
			ep->orphan = false;
			return;
		}
		u = ep->active;
		ep->active = NULL;
		if (!u)
			return;
		if (status >= 0) {
			if (ep->address & USB_DIR_IN)
				memcpy(u->urb.transfer_buffer, ep->bounce, min_t(int, status, u->urb.transfer_buffer_length));
			u->urb.actual_length = status;
			finish(ep, u, 0);
		} else {
			finish(ep, u, status == -EPIPE ? -EPIPE : -EPROTO);
		}
		return;
	}
	if (list_empty(&ep->urbs))
		return;
	u = list_first_entry(&ep->urbs, struct lxurb, queue);
	if (!ep->bounce)
		ep->bounce = bounce_buffer();
	if (usb_pipecontrol(u->urb.pipe)) {
		struct usb_ctrlrequest *s = (void *)u->urb.setup_packet;
		int got = lx_usb_control(ep->index, s->bRequestType, s->bRequest, le16_to_cpu(s->wValue),
					 le16_to_cpu(s->wIndex), u->urb.transfer_buffer, le16_to_cpu(s->wLength));

		u->urb.actual_length = got > 0 ? got : 0;
		finish(ep, u, got < 0 ? got : 0);
		return;
	}
	if (u->urb.transfer_buffer_length > BOUNCE) {
		finish(ep, u, -EMSGSIZE);
		return;
	}
	if (!(ep->address & USB_DIR_IN))
		memcpy(ep->bounce, u->urb.transfer_buffer, u->urb.transfer_buffer_length);
	status = dk_usb_submit(ep->index, ep->address, ep->bounce, u->urb.transfer_buffer_length);
	if (status < 0) {
		finish(ep, u, status);
		return;
	}
	u->started = true;
	ep->busy = true;
	ep->active = u;
}

void lx_usb_run(void)
{
	for (int i = 0; i < DEVICES; i++) {
		if (!devices[i].used)
			continue;
		for (int e = 0; e < ARRAY_SIZE(devices[i].endpoints); e++)
			run_endpoint(&devices[i].endpoints[e]);
	}
}

void *usb_alloc_coherent(struct usb_device *dev, size_t size, gfp_t mem_flags, dma_addr_t *dma)
{
	void *memory = kzalloc(size, mem_flags);

	*dma = (dma_addr_t)memory;
	return memory;
}

void usb_free_coherent(struct usb_device *dev, size_t size, void *addr, dma_addr_t dma)
{
	kfree(addr);
}

int usb_bulk_msg(struct usb_device *usb_dev, unsigned int pipe, void *data, int len, int *actual_length, int timeout)
{
	struct urb *urb = usb_alloc_urb(0, GFP_KERNEL);
	unsigned long end = jiffies + msecs_to_jiffies(timeout ? timeout : 5000);
	int status;

	if (!urb)
		return -ENOMEM;
	usb_fill_bulk_urb(urb, usb_dev, pipe, data, len, NULL, NULL);
	status = usb_submit_urb(urb, GFP_KERNEL);
	while (!status && urb->status == -EINPROGRESS && time_before(jiffies, end)) {
		lx_usb_run();
		msleep(1);
	}
	if (!status && urb->status == -EINPROGRESS)
		usb_kill_urb(urb), urb->status = -ETIMEDOUT;
	if (actual_length)
		*actual_length = urb->actual_length;
	status = status ? status : urb->status;
	usb_free_urb(urb);
	return status;
}

int usb_string(struct usb_device *dev, int index, char *buf, size_t size)
{
	unsigned char descriptor[256];
	int length = usb_control_msg(dev, 0, USB_REQ_GET_DESCRIPTOR, USB_DIR_IN, USB_DT_STRING << 8 | index, 0x0409,
				     descriptor, sizeof(descriptor), 1000), n = 0;

	if (length < 2)
		return -EINVAL;
	for (int i = 2; i + 1 < length && n + 1 < size; i += 2)
		buf[n++] = descriptor[i + 1] ? '?' : descriptor[i];
	buf[n] = 0;
	return n;
}

// ---- the rest: power management and locking have nothing to do here
int usb_lock_device_for_reset(struct usb_device *udev, const struct usb_interface *iface) { return 0; }
int usb_reset_device(struct usb_device *udev) { return -ENOSYS; }
void usb_queue_reset_device(struct usb_interface *dev) { }

int usb_driver_set_configuration(struct usb_device *udev, int config) { return -ENOSYS; }

// the setup packet as one number: DerpOS's calls take six arguments at most
int lx_usb_control(int index, u8 type, u8 request, u16 value, u16 at, void *buffer, u16 length)
{
	return dk_usb_control(index, (u64)type | (u64)request << 8 | (u64)value << 16 | (u64)at << 32 | (u64)length << 48,
			      buffer);
}

// the two calls of the Linux USB core that other drivers use to test their own id tables
int usb_match_one_id(struct usb_interface *intf, const struct usb_device_id *id)
{
	struct usb_device_id table[2] = { *id };

	return lx_usb_match(intf, table) != NULL;
}
