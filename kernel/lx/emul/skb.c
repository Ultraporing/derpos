// Socket buffers: one linear piece of memory per packet.
#include <linux/skbuff.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include "derp.h"

static void set_up(struct sk_buff *skb, void *head, unsigned int room)
{
	skb->head = head;
	skb->data = head;
	skb_reset_tail_pointer(skb);
	skb->end = room;
	skb->truesize = SKB_TRUESIZE(room);
	skb->mac_header = (typeof(skb->mac_header))~0U;
	skb->transport_header = (typeof(skb->transport_header))~0U;
	refcount_set(&skb->users, 1);
	atomic_set(&skb_shinfo(skb)->dataref, 1);
}

struct sk_buff *__alloc_skb(unsigned int size, gfp_t flags, int clone, int node)
{
	unsigned int room = SKB_DATA_ALIGN(size);
	struct sk_buff *skb = dk_alloc(sizeof(*skb), 64);
	void *head = dk_alloc(room + SKB_DATA_ALIGN(sizeof(struct skb_shared_info)), 64);

	if (!skb || !head) {
		dk_free(skb);
		dk_free(head);
		return NULL;
	}
	set_up(skb, head, room);
	return skb;
}

struct sk_buff *napi_alloc_skb(struct napi_struct *napi, unsigned int length)
{
	struct sk_buff *skb = __alloc_skb(length + NET_SKB_PAD + NET_IP_ALIGN, GFP_ATOMIC, 0, NUMA_NO_NODE);

	if (skb) {
		skb_reserve(skb, NET_SKB_PAD + NET_IP_ALIGN);
		skb->dev = napi->dev;
	}
	return skb;
}

// the buffer came from __netdev_alloc_frag_align, with room for the shared info at its end
struct sk_buff *napi_build_skb(void *data, unsigned int frag_size)
{
	struct sk_buff *skb = dk_alloc(sizeof(*skb), 64);

	if (!skb || frag_size < SKB_DATA_ALIGN(sizeof(struct skb_shared_info))) {
		dk_free(skb);
		return NULL;
	}
	memset(data + frag_size - SKB_DATA_ALIGN(sizeof(struct skb_shared_info)), 0, sizeof(struct skb_shared_info));
	set_up(skb, data, frag_size - SKB_DATA_ALIGN(sizeof(struct skb_shared_info)));
	return skb;
}

static void release(struct sk_buff *skb)
{
	int i;

	if (!skb || !refcount_dec_and_test(&skb->users))
		return;
	for (i = 0; i < skb_shinfo(skb)->nr_frags; i++)
		lx_buffer_free(skb_frag_address(&skb_shinfo(skb)->frags[i]));
	lx_buffer_free(skb->head);
	dk_free(skb);
}

void sk_skb_reason_drop(struct sock *sk, struct sk_buff *skb, enum skb_drop_reason reason)
{
	release(skb);
}

void dev_kfree_skb_any_reason(struct sk_buff *skb, enum skb_drop_reason reason)
{
	release(skb);
}

void napi_consume_skb(struct sk_buff *skb, int budget)
{
	release(skb);
}

void *skb_put(struct sk_buff *skb, unsigned int length)
{
	void *tail = skb_tail_pointer(skb);

	if (length > skb->end - skb->tail) {
		pr_err("derp: packet longer than its buffer\n");
		BUG();
	}
	skb->tail += length;
	skb->len += length;
	return tail;
}

int ___pskb_trim(struct sk_buff *skb, unsigned int length)
{
	if (length < skb->len) {
		skb->len = length;
		skb_set_tail_pointer(skb, length);
	}
	return 0;
}

void skb_trim(struct sk_buff *skb, unsigned int length)
{
	___pskb_trim(skb, length);
}

int __skb_pad(struct sk_buff *skb, int pad, bool free_on_error)
{
	if (pad < 0 || skb->end - skb->tail < pad) {
		if (free_on_error)
			release(skb);
		return -ENOMEM;
	}
	memset(skb_tail_pointer(skb), 0, pad);
	return 0;
}

void skb_add_rx_frag_netmem(struct sk_buff *skb, int i, netmem_ref memory, int offset, int size, unsigned int truesize)
{
	skb_fill_netmem_desc(skb, i, memory, offset, size);
	skb->len += size;
	skb->data_len += size;
	skb->truesize += truesize;
}

// moves bytes of the fragments behind the linear part
void *__pskb_pull_tail(struct sk_buff *skb, int delta)
{
	struct skb_shared_info *info = skb_shinfo(skb);

	if (delta < 0 || delta > skb->data_len || delta > skb->end - skb->tail)
		return NULL;
	while (delta && info->nr_frags) {
		skb_frag_t *frag = &info->frags[0];
		unsigned int take = min_t(unsigned int, delta, skb_frag_size(frag));

		memcpy(skb_tail_pointer(skb), skb_frag_address(frag), take);
		skb->tail += take;
		skb->data_len -= take;
		delta -= take;
		skb_frag_off_add(frag, take);
		skb_frag_size_sub(frag, take);
		if (!skb_frag_size(frag)) {
			lx_buffer_free(skb_frag_address(frag));
			memmove(frag, frag + 1, --info->nr_frags * sizeof(*frag));
		}
	}
	return skb_tail_pointer(skb);
}

int pskb_expand_head(struct sk_buff *skb, int head, int tail, gfp_t flags)
{
	return -ENOMEM;
}

int skb_copy_bits(const struct sk_buff *skb, int offset, void *to, int length)
{
	int i, start = 0, size = skb_headlen(skb);
	const void *from = skb->data;

	if (offset < 0 || length < 0 || offset > skb->len - length)
		return -EFAULT;
	// the linear part, then the fragments
	for (i = 0; length; i++) {
		if (offset < start + size) {
			int take = min(length, start + size - offset);

			memcpy(to, from + offset - start, take);
			to += take;
			offset += take;
			length -= take;
		}
		if (!length)
			break;
		if (i >= skb_shinfo(skb)->nr_frags)
			return -EFAULT;
		start += size;
		size = skb_frag_size(&skb_shinfo(skb)->frags[i]);
		from = skb_frag_address(&skb_shinfo(skb)->frags[i]);
	}
	return 0;
}

void skb_tstamp_tx(struct sk_buff *skb, struct skb_shared_hwtstamps *stamps)
{
}

__be16 eth_type_trans(struct sk_buff *skb, struct net_device *dev)
{
	const struct ethhdr *header = (const struct ethhdr *)skb->data;

	skb->dev = dev;
	skb_reset_mac_header(skb);
	if (skb->len < ETH_HLEN)
		return 0;
	skb->data += ETH_HLEN;
	skb->len -= ETH_HLEN;
	return header->h_proto;
}
