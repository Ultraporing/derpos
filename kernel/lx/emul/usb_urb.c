// URBs and the other transfers of the small USB core. Each endpoint runs one URB at a time through DerpOS's transfers;
// completions run from lx_run.
#include <linux/kref.h>
#include <linux/delay.h>
#include "usb_lx.h"

// one transfer: drivers queue receive buffers of up to 63 KiB (aqc111), DerpOS takes up to 64 KiB
#define BOUNCE 65536
#define CONTROL 4096
#define IN_PROGRESS (-115)

struct lxurb {
	struct list_head queue;
	bool started;
	bool cancelled;
	struct urb urb;			// last: the iso packets follow
};

int usb_control_msg(struct usb_device *dev, unsigned int pipe, __u8 request, __u8 requesttype, __u16 value,
		    __u16 index, void *data, __u16 size, int timeout)
{
	unsigned char *buffer;
	int result;

	// its number may be another device's by now
	if (dev->state == USB_STATE_NOTATTACHED)
		return -ENODEV;
	if (size > CONTROL)
		return -ENOMEM;
	buffer = dk_alloc(CONTROL, CONTROL);
	if (!buffer)
		return -ENOMEM;
	if (!(requesttype & USB_DIR_IN))
		memcpy(buffer, data, size);
	result = lx_usb_control(dev->devnum - 1, requesttype, request, value, index, buffer, size);
	if (result > 0 && (requesttype & USB_DIR_IN))
		memcpy(data, buffer, min_t(int, result, size));
	dk_free(buffer);
	return result;
}

int usb_clear_halt(struct usb_device *dev, int pipe)
{
	int endpoint = usb_pipeendpoint(pipe) | (usb_pipein(pipe) ? USB_DIR_IN : 0);

	return usb_control_msg(dev, usb_sndctrlpipe(dev, 0), USB_REQ_CLEAR_FEATURE, USB_RECIP_ENDPOINT,
			       USB_ENDPOINT_HALT, endpoint, NULL, 0, 1000) < 0 ? -EPIPE : 0;
}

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
	struct lxdev *ld = lx_usb_find(urb->dev->devnum - 1);
	unsigned int address = usb_pipeendpoint(urb->pipe) | (usb_pipein(urb->pipe) ? USB_DIR_IN : 0);

	if (!ld || ld->udev != urb->dev || urb->dev->state == USB_STATE_NOTATTACHED)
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
	ep->maxpacket = usb_maxpacket(urb->dev, urb->pipe);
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

// what a driver is told when a transfer fails: after "shut down" (the device is gone) it does not try again
static int failure(int status)
{
	return status == -EPIPE ? -EPIPE : status == -ENODEV ? -ESHUTDOWN : -EPROTO;
}

// a transfer of DerpOS is going: has it ended?
static void end_transfer(struct endpoint *ep)
{
	int status = dk_usb_poll(ep->index, ep->address);
	struct lxurb *u = ep->active;
	bool in = ep->address & USB_DIR_IN;
	unsigned int length;

	if (status == IN_PROGRESS)
		return;
	ep->busy = false;
	if (ep->orphan || !u) {
		ep->orphan = false;
		ep->zlp = false;
		ep->active = NULL;
		return;
	}
	length = u->urb.transfer_buffer_length;
	// data of whole packets does not end by itself: an empty packet does, when the driver asks for one
	if (status >= 0 && !in && !ep->zlp && (u->urb.transfer_flags & URB_ZERO_PACKET) && length && ep->maxpacket &&
	    length % ep->maxpacket == 0 && dk_usb_submit(ep->index, ep->address, ep->bounce, 0) == 0) {
		ep->zlp = true;
		ep->busy = true;
		return;
	}
	ep->active = NULL;
	if (status < 0) {
		ep->zlp = false;
		finish(ep, u, failure(status));
		return;
	}
	if (ep->zlp)
		status = length;
	ep->zlp = false;
	status = min_t(unsigned int, status, length);
	if (in)
		memcpy(u->urb.transfer_buffer, ep->bounce, status);
	u->urb.actual_length = status;
	finish(ep, u, 0);
}

// A control URB is transferred by the calling thread, and the others run meanwhile: it can be unlinked, or its device
// can go, before the transfer ends. So the transfer has a buffer of its own and the URB a reference of its own.
static void run_control(struct endpoint *ep, struct lxurb *u)
{
	struct usb_ctrlrequest *s = (void *)u->urb.setup_packet;
	unsigned int length = le16_to_cpu(s->wLength);
	bool in = s->bRequestType & USB_DIR_IN;
	unsigned char *buffer;
	int got;

	if (length > CONTROL || length > u->urb.transfer_buffer_length) {
		finish(ep, u, -EMSGSIZE);
		return;
	}
	buffer = dk_alloc(CONTROL, CONTROL);
	if (!buffer) {
		finish(ep, u, -ENOMEM);
		return;
	}
	if (!in && length)
		memcpy(buffer, u->urb.transfer_buffer, length);
	usb_get_urb(&u->urb);
	u->started = true;
	ep->busy = true;
	ep->active = u;
	ep->control = u;
	got = lx_usb_control(ep->index, s->bRequestType, s->bRequest, le16_to_cpu(s->wValue), le16_to_cpu(s->wIndex),
			     buffer, length);
	if (ep->control == u) { // the entry is still this device's
		ep->control = NULL;
		ep->busy = false;
		ep->orphan = false;
		if (ep->active == u) { // not unlinked, not flushed
			ep->active = NULL;
			if (in && got > 0)
				memcpy(u->urb.transfer_buffer, buffer, min_t(int, got, length));
			u->urb.actual_length = got > 0 ? got : 0;
			finish(ep, u, got < 0 ? failure(got) : 0);
		}
	}
	usb_free_urb(&u->urb);
	dk_free(buffer);
}

static void run_endpoint(struct endpoint *ep)
{
	struct lxurb *u;
	int status;

	if (ep->control) // its thread sees to it
		return;
	if (ep->busy) {
		end_transfer(ep);
		return;
	}
	if (list_empty(&ep->urbs))
		return;
	u = list_first_entry(&ep->urbs, struct lxurb, queue);
	if (usb_pipecontrol(u->urb.pipe)) {
		run_control(ep, u);
		return;
	}
	if (u->urb.transfer_buffer_length > BOUNCE) {
		finish(ep, u, -EMSGSIZE);
		return;
	}
	if (!ep->bounce)
		ep->bounce = dk_alloc(BOUNCE, BOUNCE);
	if (!ep->bounce) {
		finish(ep, u, -ENOMEM);
		return;
	}
	if (!(ep->address & USB_DIR_IN))
		memcpy(ep->bounce, u->urb.transfer_buffer, u->urb.transfer_buffer_length);
	status = dk_usb_submit(ep->index, ep->address, ep->bounce, u->urb.transfer_buffer_length);
	if (status < 0) {
		finish(ep, u, failure(status));
		return;
	}
	u->started = true;
	ep->busy = true;
	ep->active = u;
}

// The device is gone: every URB still queued ends now. A completion that submits again is refused.
void lx_usb_flush(struct lxdev *ld)
{
	for (int e = 0; e < ARRAY_SIZE(ld->endpoints); e++) {
		struct endpoint *ep = &ld->endpoints[e];

		ep->active = NULL;
		while (!list_empty(&ep->urbs))
			finish(ep, list_first_entry(&ep->urbs, struct lxurb, queue), -ESHUTDOWN);
		ep->busy = ep->orphan = ep->zlp = false;
	}
}

bool lx_usb_active(void)
{
	for (int i = 0; i < DEVICES; i++)
		if (lx_devices[i].used)
			return true;
	return false;
}

void lx_usb_run(void)
{
	for (int i = 0; i < DEVICES; i++) {
		// asked for each endpoint: the device can go while a control transfer waits
		for (int e = 0; e < ARRAY_SIZE(lx_devices[i].endpoints) && lx_devices[i].used; e++)
			run_endpoint(&lx_devices[i].endpoints[e]);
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

	if (length < 2 || !size)
		return -EINVAL;
	for (int i = 2; i + 1 < length && n + 1 < size; i += 2)
		buf[n++] = descriptor[i + 1] ? '?' : descriptor[i];
	buf[n] = 0;
	return n;
}

// the setup packet as one number: DerpOS's calls take six arguments at most
int lx_usb_control(int index, u8 type, u8 request, u16 value, u16 at, void *buffer, u16 length)
{
	return LX_WAITING(dk_usb_control(
		index, (u64)type | (u64)request << 8 | (u64)value << 16 | (u64)at << 32 | (u64)length << 48, buffer));
}
