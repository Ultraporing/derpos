// Network devices and NAPI. DerpOS has its own network stack: it gets whole Ethernet frames and sends whole frames.
#include <linux/netdevice.h>
#include <linux/rtnetlink.h>
#include <linux/etherdevice.h>
#include <linux/ethtool.h>
#include <linux/skbuff.h>
#include <net/gro.h>
#include "derp.h"
#include "lx_sched.h"

DEFINE_PER_CPU_ALIGNED(struct softnet_data, softnet_data);

// The registered devices. A device keeps its place (DerpOS knows it by that number), also after others are gone. A
// free place is taken again, with another serial number: DerpOS never takes the new device for the old one.
static struct net_device *devices[DK_NET_DEVICES];
static unsigned int serials[DK_NET_DEVICES], registered;
static int places; // places ever used
static LIST_HEAD(scheduled);              // NAPI instances of all devices that want a poll

struct net_device *alloc_etherdev_mqs(int size, unsigned int tx, unsigned int rx)
{
	struct net_device *dev = dk_alloc(sizeof(*dev) + size, 64);
	u8 *address = dk_alloc(MAX_ADDR_LEN, 16);

	if (!dev || !address || !tx)
		return NULL;
	dev->_tx = dk_alloc(tx * sizeof(*dev->_tx), 64);
	if (!dev->_tx)
		return NULL;
	dev->num_tx_queues = tx;
	dev->real_num_tx_queues = tx;
	while (tx--)
		dev->_tx[tx].dev = dev;
	dev->dev_addr = address;
	dev->addr_len = ETH_ALEN;
	dev->type = ARPHRD_ETHER;
	dev->hard_header_len = ETH_HLEN;
	dev->min_header_len = ETH_HLEN;
	dev->mtu = ETH_DATA_LEN;
	dev->min_mtu = ETH_MIN_MTU;
	dev->max_mtu = ETH_DATA_LEN;
	dev->flags = IFF_BROADCAST | IFF_MULTICAST;
	dev->tx_queue_len = 1000;
	INIT_LIST_HEAD(&dev->napi_list);
	mutex_init(&dev->lock);
	// no extra addresses: the driver walks these lists
	INIT_LIST_HEAD(&dev->uc.list);
	INIT_LIST_HEAD(&dev->mc.list);
	INIT_LIST_HEAD(&dev->dev_addrs.list);
	return dev;
}

static struct net_device *at(int place)
{
	return place >= 0 && place < places ? devices[place] : NULL;
}

void free_netdev(struct net_device *dev)
{
	int i;

	for (i = 0; i < places; i++)
		if (devices[i] == dev)
			devices[i] = NULL;
}

int register_netdev(struct net_device *dev)
{
	// statistics a driver counts through this_cpu_ptr: one processor here, so one block
	switch (dev->pcpu_stat_type) {
	case NETDEV_PCPU_STAT_TSTATS:
		dev->tstats = kzalloc(sizeof(*dev->tstats), GFP_KERNEL);
		break;
	case NETDEV_PCPU_STAT_LSTATS:
		dev->lstats = kzalloc(sizeof(*dev->lstats), GFP_KERNEL);
		break;
	case NETDEV_PCPU_STAT_DSTATS:
		dev->dstats = kzalloc(sizeof(*dev->dstats), GFP_KERNEL);
		break;
	default:
		break;
	}
	int place = 0;

	while (place < places && devices[place])
		place++;
	if (place < DK_NET_DEVICES) {
		snprintf(dev->name, sizeof(dev->name), "eth%d", place);
		dev->ifindex = place + 1;
		devices[place] = dev;
		serials[place] = ++registered;
		if (place == places)
			places++;
	}
	return 0;
}

// with the rtnl lock held, as cfg80211, VLAN and the drivers' own error paths call it
void unregister_netdevice_queue(struct net_device *dev, struct list_head *head)
{
	// as Linux does: a device that is up is stopped first, so that its URBs, timers and work end
	if (dev->flags & IFF_UP) {
		clear_bit(__LINK_STATE_START, &dev->state);
		if (dev->netdev_ops->ndo_stop)
			dev->netdev_ops->ndo_stop(dev);
		dev->flags &= ~IFF_UP;
	}
	free_netdev(dev);
}

void unregister_netdev(struct net_device *dev)
{
	// the lock first: an open that is under way (and sleeps) finishes, then the device is up and gets stopped
	rtnl_lock();
	unregister_netdevice_queue(dev, NULL);
	rtnl_unlock();
}

void dev_addr_mod(struct net_device *dev, unsigned int offset, const void *address, size_t length)
{
	if (offset + length <= MAX_ADDR_LEN)
		memcpy((u8 *)dev->dev_addr + offset, address, length);
}

int eth_validate_addr(struct net_device *dev)
{
	return is_valid_ether_addr(dev->dev_addr) ? 0 : -EADDRNOTAVAIL;
}

void netif_carrier_on(struct net_device *dev)
{
	clear_bit(__LINK_STATE_NOCARRIER, &dev->state);
}

void netif_carrier_off(struct net_device *dev)
{
	set_bit(__LINK_STATE_NOCARRIER, &dev->state);
}

void netif_device_attach(struct net_device *dev)
{
	set_bit(__LINK_STATE_PRESENT, &dev->state);
}

void netif_device_detach(struct net_device *dev)
{
	clear_bit(__LINK_STATE_PRESENT, &dev->state);
}

void netif_tx_wake_queue(struct netdev_queue *queue)
{
	clear_bit(__QUEUE_STATE_DRV_XOFF, &queue->state);
}

void netif_napi_add_weight_locked(struct net_device *dev, struct napi_struct *napi,
				  int (*poll)(struct napi_struct *, int), int weight)
{
	napi->dev = dev;
	napi->poll = poll;
	napi->weight = weight;
	INIT_LIST_HEAD(&napi->poll_list);
	// disabled until napi_enable
	set_bit(NAPI_STATE_SCHED, &napi->state);
}

void netif_napi_set_irq_locked(struct napi_struct *napi, int irq)
{
}

void netif_queue_set_napi(struct net_device *dev, unsigned int queue, enum netdev_queue_type type,
			  struct napi_struct *napi)
{
}

void napi_enable(struct napi_struct *napi)
{
	clear_bit(NAPI_STATE_SCHED, &napi->state);
}

void napi_disable(struct napi_struct *napi)
{
	set_bit(NAPI_STATE_SCHED, &napi->state);
	list_del_init(&napi->poll_list);
}

bool napi_schedule_prep(struct napi_struct *napi)
{
	return !test_and_set_bit(NAPI_STATE_SCHED, &napi->state);
}

void __napi_schedule(struct napi_struct *napi)
{
	list_move_tail(&napi->poll_list, &scheduled);
	lx_softirq_raise();
}

bool napi_complete_done(struct napi_struct *napi, int done)
{
	list_del_init(&napi->poll_list);
	clear_bit(NAPI_STATE_SCHED, &napi->state);
	return true;
}

// one poll of each; those that are not done stay for the next round
void lx_netdev_poll(void)
{
	LIST_HEAD(now);

	list_splice_init(&scheduled, &now);
	while (!list_empty(&now)) {
		struct napi_struct *napi = list_first_entry(&now, struct napi_struct, poll_list);

		list_move_tail(&napi->poll_list, &scheduled);
		napi->poll(napi, napi->weight);
	}
	if (!list_empty(&scheduled))
		lx_softirq_raise();
}

// A received frame goes to DerpOS under the number of the device it came in on; one of no device DerpOS knows is
// dropped. `eth_type_trans` has taken the Ethernet header off the front: the frame starts at the MAC header.
void lx_net_deliver(const struct sk_buff *skb)
{
	int place = skb->dev ? skb->dev->ifindex - 1 : -1;
	unsigned long length = skb->len + ETH_HLEN;

	if (!at(place) || at(place) != skb->dev) {
		if (places != 1)
			return;
		place = 0;
	}
	if (!skb_is_nonlinear(skb)) {
		dk_net_frame(place, skb_mac_header(skb), length);
	} else if (skb->len <= ETH_DATA_LEN) {
		// one copy for the whole frame: its parts are not one block
		static u8 frame[ETH_FRAME_LEN];

		memcpy(frame, skb_mac_header(skb), ETH_HLEN);
		if (!skb_copy_bits(skb, 0, frame + ETH_HLEN, skb->len))
			dk_net_frame(place, frame, length);
	}
}

gro_result_t gro_receive_skb(struct gro_node *gro, struct sk_buff *skb)
{
	lx_net_deliver(skb);
	dev_kfree_skb_any_reason(skb, SKB_CONSUMED);
	return GRO_NORMAL;
}

int lx_net_count(void)
{
	return places;
}

unsigned int lx_net_serial(int place)
{
	return at(place) ? serials[place] : 0;
}

int lx_net_open(int place, unsigned char *mac)
{
	struct net_device *device = at(place);
	unsigned int serial = lx_net_serial(place);
	int error;

	if (!device)
		return -ENODEV;
	rtnl_lock();
	// gone while this waited for the lock (a USB adapter pulled out)
	if (at(place) != device || lx_net_serial(place) != serial) {
		rtnl_unlock();
		return -ENODEV;
	}
	set_bit(__LINK_STATE_PRESENT, &device->state);
	set_bit(__LINK_STATE_START, &device->state);
	error = device->netdev_ops->ndo_open(device);
	if (!error) {
		device->flags |= IFF_UP;
		if (device->netdev_ops->ndo_set_rx_mode)
			device->netdev_ops->ndo_set_rx_mode(device);
	}
	rtnl_unlock();
	if (error)
		return error;
	memcpy(mac, device->dev_addr, ETH_ALEN);
	return 0;
}

int lx_net_carrier(int place)
{
	struct net_device *device = at(place);

	return device && netif_carrier_ok(device);
}

// A full queue or a lost link for a moment is normal. One that stays says why DerpOS cannot send, once (#209).
static void say_refused(const struct net_device *device, int place)
{
	static unsigned long since[DK_NET_DEVICES]; // the first send refused in a row, 0: none
	static unsigned int last[DK_NET_DEVICES];   // the serial number this is about
	static bool said[DK_NET_DEVICES];
	bool link = netif_carrier_ok(device), stopped = netif_queue_stopped(device);

	if ((link && !stopped) || last[place] != serials[place]) {
		last[place] = serials[place];
		since[place] = 0;
		said[place] = false;
	}
	if (link && !stopped)
		return;
	if (!since[place]) {
		since[place] = jiffies;
	} else if (!said[place] && time_after(jiffies, since[place] + HZ / 2)) {
		said[place] = true;
		pr_warn("%s: not sending: %s\n", device->name, link ? "transmit queue stopped" : "no link");
	}
}

int lx_net_xmit(int place, const void *frame, unsigned long length)
{
	struct net_device *device = at(place);
	struct sk_buff *skb;

	if (!device || length < ETH_HLEN || length > ETH_FRAME_LEN)
		return 0;
	say_refused(device, place);
	if (!netif_carrier_ok(device) || netif_queue_stopped(device))
		return 0;
	skb = __alloc_skb(max_t(unsigned long, length, ETH_ZLEN), GFP_ATOMIC, 0, NUMA_NO_NODE);
	if (!skb)
		return 0;
	memcpy(skb_put(skb, length), frame, length);
	skb->dev = device;
	skb_reset_mac_header(skb);
	skb_set_network_header(skb, ETH_HLEN);
	skb->protocol = ((const struct ethhdr *)frame)->h_proto;
	if (device->netdev_ops->ndo_start_xmit(skb, device) != NETDEV_TX_OK) {
		dev_kfree_skb_any_reason(skb, SKB_DROP_REASON_NOT_SPECIFIED);
		return 0;
	}
	return 1;
}

// ethtool is not offered
void ethtool_convert_legacy_u32_to_link_mode(unsigned long *to, u32 from)
{
	bitmap_zero(to, __ETHTOOL_LINK_MODE_MASK_NBITS);
	to[0] = from;
}

bool ethtool_convert_link_mode_to_legacy_u32(u32 *to, const unsigned long *from)
{
	*to = from[0];
	return true;
}

int ethtool_op_get_ts_info(struct net_device *dev, struct kernel_ethtool_ts_info *info)
{
	return 0;
}
