// Batch 7: what usbnet and the USB network drivers need beyond the USB core: packet queues, wait queues, anchors,
// string conversion, and cdc_ether (its helper functions are used by several other drivers) compiled in.
#include <linux/module.h>
#include <linux/usb.h>
#include <linux/skbuff.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/ethtool.h>
#include <linux/mii.h>
#include <linux/wait.h>
#include <linux/scatterlist.h>
#include <linux/workqueue.h>
#include <linux/kstrtox.h>
#include <linux/crc16.h>
#include <linux/usb/usbnet.h>
#include <linux/usb/cdc.h>
#include "derp.h"

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- packet queues
LX(struct sk_buff *, skb_dequeue, (struct sk_buff_head *list))
{
	struct sk_buff *skb = skb_peek(list);

	if (skb)
		__skb_unlink(skb, list);
	return skb;
}

LX(void, skb_queue_tail, (struct sk_buff_head *list, struct sk_buff *newsk)) { __skb_queue_tail(list, newsk); }

LX(void, skb_queue_purge_reason, (struct sk_buff_head *list, enum skb_drop_reason reason))
{
	struct sk_buff *skb;

	while ((skb = derp_skb_dequeue(list)))
		kfree_skb(skb);
}

LX(struct sk_buff *, skb_clone, (struct sk_buff *skb, gfp_t gfp))
{
	struct sk_buff *copy = alloc_skb(skb_end_offset(skb), gfp);

	if (!copy)
		return NULL;
	skb_reserve(copy, skb_headroom(skb));
	skb_put_data(copy, skb->data, skb->len);
	copy->dev = skb->dev;
	copy->protocol = skb->protocol;
	return copy;
}

// ---- wait queues and work queues
LX(void, add_wait_queue, (struct wait_queue_head *wq_head, struct wait_queue_entry *wq_entry)) { list_add(&wq_entry->entry, &wq_head->head); }
LX(void, remove_wait_queue, (struct wait_queue_head *wq_head, struct wait_queue_entry *wq_entry)) { list_del(&wq_entry->entry); }
LX(int, default_wake_function, (struct wait_queue_entry *wq_entry, unsigned mode, int flags, void *key)) { return 0; }
struct workqueue_struct *derp_system_bh_wq __asm__("system_bh_wq");
// work.c tells bottom half work by this address
static long the_bh_queue;
struct workqueue_struct *derp_system_bh_wq = (struct workqueue_struct *)&the_bh_queue;
struct workqueue_struct *derp_system_long_wq __asm__("system_long_wq");
struct workqueue_struct *derp_system_long_wq;

// ---- strings and checksums
LX(int, hex2bin, (u8 *dst, const char *src, size_t count))
{
	while (count--) {
		int hi = hex_to_bin(*src++), lo = hex_to_bin(*src++);

		if (hi < 0 || lo < 0)
			return -EINVAL;
		*dst++ = hi << 4 | lo;
	}
	return 0;
}

LX(unsigned long, simple_strtoul, (const char *cp, char **endp, unsigned int base))
{
	unsigned long long value = 0;

	if (kstrtoull(cp, base, &value))
		value = 0;
	if (endp)
		*endp = (char *)cp + strlen(cp);
	return value;
}

LX(char *, strsep, (char **s, const char *ct))
{
	char *start = *s, *end;

	if (!start)
		return NULL;
	end = strpbrk(start, ct);
	if (end)
		*end++ = 0;
	*s = end;
	return start;
}

LX(int, kstrtobool, (const char *s, bool *res))
{
	if (!s)
		return -EINVAL;
	switch (s[0]) {
	case 'y': case 'Y': case '1': *res = true; return 0;
	case 'n': case 'N': case '0': *res = false; return 0;
	}
	return -EINVAL;
}

LX(int, kstrtou8, (const char *s, unsigned int base, u8 *res))
{
	unsigned long long value;
	int error = kstrtoull(s, base, &value);

	if (error)
		return error;
	if (value > 255)
		return -ERANGE;
	*res = value;
	return 0;
}

LX(u16, crc16, (u16 crc, const u8 *buffer, size_t len))
{
	while (len--) {
		crc ^= *buffer++;
		for (int i = 0; i < 8; i++)
			crc = crc & 1 ? (crc >> 1) ^ 0xA001 : crc >> 1;
	}
	return crc;
}

const struct kernel_param_ops param_ops_charp = { };
LX(int, __printk_ratelimit, (const char *func)) { return 1; }
LX(unsigned long, round_jiffies_relative, (unsigned long j)) { return j; }
LX(int, mutex_trylock, (struct mutex *lock)) { return 1; }

// ---- scatter lists
LX(void, sg_init_table, (struct scatterlist *sgl, unsigned int nents))
{
	memset(sgl, 0, nents * sizeof(*sgl));
	if (nents)
		sg_mark_end(&sgl[nents - 1]);
}

// ---- USB: anchors, endpoints, messages
static struct usb_host_endpoint *find_endpoint(const struct usb_interface *intf, u8 address)
{
	struct usb_host_interface *alt = intf->cur_altsetting;

	for (int i = 0; i < alt->desc.bNumEndpoints; i++)
		if (alt->endpoint[i].desc.bEndpointAddress == address)
			return &alt->endpoint[i];
	return NULL;
}

LX(struct urb *, usb_get_from_anchor, (struct usb_anchor *anchor))
{
	struct urb *urb = list_first_entry_or_null(&anchor->urb_list, struct urb, anchor_list);

	if (urb) {
		list_del_init(&urb->anchor_list);
		urb->anchor = NULL;
	}
	return urb;
}

LX(int, usb_check_bulk_endpoints, (const struct usb_interface *intf, const u8 *ep_addrs))
{
	for (; *ep_addrs; ep_addrs++) {
		struct usb_host_endpoint *ep = find_endpoint(intf, *ep_addrs);

		if (!ep || !usb_endpoint_xfer_bulk(&ep->desc))
			return 0;
	}
	return 1;
}

LX(int, usb_check_int_endpoints, (const struct usb_interface *intf, const u8 *ep_addrs))
{
	for (; *ep_addrs; ep_addrs++) {
		struct usb_host_endpoint *ep = find_endpoint(intf, *ep_addrs);

		if (!ep || !usb_endpoint_xfer_int(&ep->desc))
			return 0;
	}
	return 1;
}

LX(struct usb_host_interface *, usb_altnum_to_altsetting, (const struct usb_interface *intf, unsigned int altnum))
{
	for (int i = 0; i < intf->num_altsetting; i++)
		if (intf->altsetting[i].desc.bAlternateSetting == altnum)
			return &intf->altsetting[i];
	return NULL;
}

LX(int, usb_interrupt_msg, (struct usb_device *usb_dev, unsigned int pipe, void *data, int len, int *actual_length, int timeout))
{
	return usb_bulk_msg(usb_dev, pipe, data, len, actual_length, timeout);
}

LX(int, usb_reset_configuration, (struct usb_device *dev)) { return 0; }

LX(int, usb_control_msg_send, (struct usb_device *dev, __u8 endpoint, __u8 request, __u8 requesttype, __u16 value,
			       __u16 index, const void *driver_data, __u16 size, int timeout, gfp_t memflags))
{
	int result = usb_control_msg(dev, usb_sndctrlpipe(dev, endpoint), request, requesttype & ~USB_DIR_IN, value, index,
				     (void *)driver_data, size, timeout);

	return result < 0 ? result : result == size ? 0 : -EINVAL;
}

LX(int, usb_control_msg_recv, (struct usb_device *dev, __u8 endpoint, __u8 request, __u8 requesttype, __u16 value,
			       __u16 index, void *driver_data, __u16 size, int timeout, gfp_t memflags))
{
	int result = usb_control_msg(dev, usb_rcvctrlpipe(dev, endpoint), request, requesttype | USB_DIR_IN, value, index,
				     driver_data, size, timeout);

	return result < 0 ? result : result == size ? 0 : -EREMOTEIO;
}

// ---- delayed work switches and page allocation
LX(bool, disable_delayed_work, (struct delayed_work *dwork)) { return cancel_delayed_work(dwork); }
LX(bool, disable_delayed_work_sync, (struct delayed_work *dwork)) { return cancel_delayed_work_sync(dwork); }
LX(bool, enable_delayed_work, (struct delayed_work *dwork)) { return true; }
LX(unsigned long, get_free_pages_noprof, (gfp_t gfp_mask, unsigned int order))
{
	struct page *page = __alloc_pages_noprof(gfp_mask, order, NUMA_NO_NODE, NULL);

	return page ? (unsigned long)page_address(page) : 0;
}
LX(void, free_pages, (unsigned long addr, unsigned int order)) { __free_pages(virt_to_page((void *)addr), order); }

// ---- cdc_ether: the other USB drivers call its bind functions, so it is part of the layer; usb.c registers it
#undef module_usb_driver
#define module_usb_driver(x)
#include "drivers/net/usb/cdc_ether.c"

void lx_usb_builtin_ncm(void);
void lx_usb_builtin(void)
{
	static bool done;

	if (!done) {
		done = true;
		usb_register(&cdc_driver);
		lx_usb_builtin_ncm();
	}
}

// `current`, one processor here. Nothing has a task, but waiting code writes its state (a device that is stopped or
// unplugged): all of it lands in one task that nobody schedules.
static struct task_struct the_task;
struct task_struct *derp_current_task __asm__("current_task");
struct task_struct *derp_current_task = &the_task;

// ---- the last four
LX(int, hex_to_bin, (unsigned char ch))
{
	if (ch >= '0' && ch <= '9')
		return ch - '0';
	ch |= 0x20;
	return ch >= 'a' && ch <= 'f' ? ch - 'a' + 10 : -1;
}

LX(char *, strpbrk, (const char *cs, const char *ct))
{
	for (; *cs; cs++)
		if (strchr(ct, *cs))
			return (char *)cs;
	return NULL;
}

LX(int, kstrtoull, (const char *s, unsigned int base, unsigned long long *res))
{
	unsigned long long value = 0;
	int digits = 0;

	if (*s == '+')
		s++;
	if (base == 0) {
		if (s[0] == '0' && (s[1] | 0x20) == 'x') { base = 16; s += 2; }
		else if (s[0] == '0' && s[1]) { base = 8; s++; }
		else base = 10;
	} else if (base == 16 && s[0] == '0' && (s[1] | 0x20) == 'x') {
		s += 2;
	}
	for (; *s && *s != '\n'; s++, digits++) {
		int digit = hex_to_bin(*s);

		if (digit < 0 || digit >= base)
			return -EINVAL;
		value = value * base + digit;
	}
	if (!digits)
		return -EINVAL;
	*res = value;
	return 0;
}

LX(int, cdc_parse_cdc_header, (struct usb_cdc_parsed_header *hdr, struct usb_interface *intf, u8 *buffer, int buflen))
{
	int count = 0;

	memset(hdr, 0, sizeof(*hdr));
	for (; buflen >= 3 && buffer[0] >= 3 && buffer[0] <= buflen; buflen -= buffer[0], buffer += buffer[0]) {
		if (buffer[1] != USB_DT_CS_INTERFACE)
			continue;
		switch (buffer[2]) {
		case USB_CDC_UNION_TYPE:
			if (!hdr->usb_cdc_union_desc && buffer[0] >= sizeof(struct usb_cdc_union_desc))
				hdr->usb_cdc_union_desc = (void *)buffer, count++;
			break;
		case USB_CDC_HEADER_TYPE:
			if (!hdr->usb_cdc_header_desc && buffer[0] >= sizeof(struct usb_cdc_header_desc))
				hdr->usb_cdc_header_desc = (void *)buffer, count++;
			break;
		case USB_CDC_ETHERNET_TYPE:
			if (!hdr->usb_cdc_ether_desc && buffer[0] >= sizeof(struct usb_cdc_ether_desc))
				hdr->usb_cdc_ether_desc = (void *)buffer, count++;
			break;
		case USB_CDC_NCM_TYPE:
			if (!hdr->usb_cdc_ncm_desc && buffer[0] >= sizeof(struct usb_cdc_ncm_desc))
				hdr->usb_cdc_ncm_desc = (void *)buffer, count++;
			break;
		case USB_CDC_ACM_TYPE:
			if (!hdr->usb_cdc_acm_descriptor && buffer[0] >= sizeof(struct usb_cdc_acm_descriptor))
				hdr->usb_cdc_acm_descriptor = (void *)buffer, count++;
			break;
		case USB_CDC_CALL_MANAGEMENT_TYPE:
			if (!hdr->usb_cdc_call_mgmt_descriptor && buffer[0] >= sizeof(struct usb_cdc_call_mgmt_descriptor))
				hdr->usb_cdc_call_mgmt_descriptor = (void *)buffer, count++;
			break;
		}
	}
	return count;
}
