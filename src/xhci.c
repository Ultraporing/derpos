/* xHCI USB host controller driver. Polled (no interrupts), devices on root
   ports only (no hubs), first configuration only, no hot plug: devices are
   enumerated once by usb_init. Class drivers: usb_kbd.c, usb_storage.c. */
#include "usb.h"
#include "storage.h"

#define MAX_HC 4
#define MAX_DEVICES 16
#define RING_TRBS 256 /* one page; on command/transfer rings the last is a link TRB */

/* TRB types */
#define TRB_NORMAL         1
#define TRB_SETUP          2
#define TRB_DATA           3
#define TRB_STATUS         4
#define TRB_LINK           6
#define TRB_ENABLE_SLOT    9
#define TRB_ADDRESS_DEVICE 11
#define TRB_CONFIGURE_EP   12
#define TRB_EVALUATE       13
#define TRB_RESET_EP       14
#define TRB_SET_DEQUEUE    16
#define TRB_TRANSFER_EVENT 32
#define TRB_COMMAND_EVENT  33
/* TRB control bits */
#define TRB_ISP (1u << 2)
#define TRB_IOC (1u << 5)
#define TRB_IDT (1u << 6)

/* Completion codes */
#define CC_SUCCESS 1
#define CC_STALL   6
#define CC_SHORT   13

/* Operational registers (byte offsets) */
#define USBCMD   0x00
#define USBSTS   0x04
#define PAGESIZE 0x08
#define CRCR     0x18
#define DCBAAP   0x30
#define CONFIG   0x38
/* Interrupter 0 (runtime registers) */
#define ERSTSZ 0x28
#define ERSTBA 0x30
#define ERDP   0x38

/* PORTSC */
#define PORT_CCS     (1u << 0)
#define PORT_PED     (1u << 1)
#define PORT_PR      (1u << 4)
#define PORT_PP      (1u << 9)
#define PORT_PRC     (1u << 21)
#define PORT_WRC     (1u << 19)
#define PORT_WPR     (1u << 31)
#define PORT_CHANGES 0x00FE0000u /* write-1-to-clear change bits */
#define PORT_KEEP    0x0E00C3E0u /* bits that may be written back unchanged */

struct xhci {
    uint32_t pci;
    volatile uint8_t *cap, *op, *rt;
    volatile uint32_t *db;
    unsigned ctx_size, max_slots, ports;
    uint64_t *dcbaa;
    struct usb_ring cmd;
    volatile uint32_t *events;
    unsigned ev_index;
    uint32_t ev_cycle;
    uint64_t cmd_trb;
    int cmd_done, dead;
    uint8_t cmd_cc, cmd_slot;
    uint8_t port_major[256]; /* USB major version of each root port (2 or 3) */
    struct usb_device *slot_dev[256];
};

static struct xhci hcs[MAX_HC];
static int hc_count;
static struct usb_device devices[MAX_DEVICES];
static int device_count;
static int storage_found;

static uint32_t rd32(volatile uint8_t *base, uint32_t off)
{
    return *(volatile uint32_t *)(base + off);
}

static void wr32(volatile uint8_t *base, uint32_t off, uint32_t value)
{
    *(volatile uint32_t *)(base + off) = value;
}

static void wr64(volatile uint8_t *base, uint32_t off, uint64_t value)
{
    wr32(base, off, (uint32_t)value);
    wr32(base, off + 4, (uint32_t)(value >> 32));
}

/* Timing. The timer may not be trustworthy, so every wait counts port 0x80
   writes (about 1 us each on real hardware) and uses the timer only as a
   second limit. */
struct timeout {
    uint64_t count, limit, tick_end;
};

static void timeout_start(struct timeout *t, unsigned ms)
{
    t->count = 0;
    t->limit = (uint64_t)ms * 2000;
    t->tick_end = timer_ticks() + ((uint64_t)ms * TIMER_HZ + 999) / 1000 + 2;
}

static int timeout_expired(struct timeout *t)
{
    __outbyte(0x80, 0);
    return ++t->count >= t->limit || timer_ticks() >= t->tick_end;
}

void usb_delay(unsigned ms)
{
    uint64_t end = timer_ticks() + ((uint64_t)ms * TIMER_HZ + 999) / 1000 + 1;
    for (uint64_t i = 0; i < (uint64_t)ms * 4000; i++) {
        if (i >= (uint64_t)ms * 1000 && timer_ticks() >= end)
            break;
        __outbyte(0x80, 0);
    }
}

static void *zalloc_page(void)
{
    void *p = page_alloc(1);
    if (p)
        memset(p, 0, PAGE_SIZE);
    return p;
}

/* Rings */

static int ring_init(struct usb_ring *r)
{
    volatile uint32_t *t = zalloc_page();
    if (!t)
        return -1;
    volatile uint32_t *link = t + (RING_TRBS - 1) * 4;
    link[0] = (uint32_t)(uint64_t)t;
    link[1] = (uint32_t)((uint64_t)t >> 32);
    link[3] = (TRB_LINK << 10) | 2; /* toggle cycle; cycle bit set when we wrap */
    r->trb = t;
    r->index = 0;
    r->cycle = 1;
    return 0;
}

static uint64_t ring_head(const struct usb_ring *r)
{
    return (uint64_t)(r->trb + r->index * 4);
}

/* Writes one TRB and returns its address. The cycle bit is written last. */
static uint64_t ring_push(struct usb_ring *r, uint64_t param, uint32_t status, uint32_t control)
{
    volatile uint32_t *t = r->trb + r->index * 4;
    t[0] = (uint32_t)param;
    t[1] = (uint32_t)(param >> 32);
    t[2] = status;
    _ReadWriteBarrier();
    t[3] = control | r->cycle;
    uint64_t addr = (uint64_t)t;
    if (++r->index == RING_TRBS - 1) {
        volatile uint32_t *link = r->trb + r->index * 4;
        link[3] = (TRB_LINK << 10) | 2 | r->cycle;
        r->index = 0;
        r->cycle ^= 1;
    }
    _mm_mfence();
    return addr;
}

/* Events */

static void transfer_event(struct usb_ep *ep, uint64_t trb, uint32_t status)
{
    uint8_t cc = (uint8_t)(status >> 24);
    if (!ep->busy)
        return;
    if (cc == CC_SUCCESS || cc == CC_SHORT) {
        if (trb == ep->data_trb)
            ep->residual = status & 0xFFFFFF;
        if (trb != ep->last_trb)
            return; /* e.g. short data stage of a control transfer; status follows */
    }
    ep->cc = cc;
    ep->busy = 0;
}

static void handle_events(struct xhci *hc)
{
    int any = 0;
    for (;;) {
        volatile uint32_t *e = hc->events + hc->ev_index * 4;
        uint32_t control = e[3];
        if ((control & 1) != hc->ev_cycle)
            break;
        uint64_t trb = e[0] | (uint64_t)e[1] << 32;
        uint32_t status = e[2];
        unsigned type = (control >> 10) & 63, slot = control >> 24;
        if (type == TRB_COMMAND_EVENT && trb == hc->cmd_trb) {
            hc->cmd_cc = (uint8_t)(status >> 24);
            hc->cmd_slot = (uint8_t)slot;
            hc->cmd_done = 1;
        } else if (type == TRB_TRANSFER_EVENT && hc->slot_dev[slot]) {
            transfer_event(&hc->slot_dev[slot]->ep[(control >> 16) & 31], trb, status);
        } /* port status changes etc. are ignored: no hot plug */
        any = 1;
        if (++hc->ev_index == RING_TRBS) {
            hc->ev_index = 0;
            hc->ev_cycle ^= 1;
        }
    }
    if (any) /* bit 3: clear Event Handler Busy */
        wr64(hc->rt, ERDP, (uint64_t)(hc->events + hc->ev_index * 4) | 8);
}

/* Commands */

static int command(struct xhci *hc, uint64_t param, uint32_t control, uint8_t *slot)
{
    struct timeout t;
    if (hc->dead)
        return -1;
    hc->cmd_done = 0;
    hc->cmd_trb = ring_push(&hc->cmd, param, 0, control);
    hc->db[0] = 0;
    timeout_start(&t, 2000);
    for (;;) {
        handle_events(hc);
        if (hc->cmd_done)
            break;
        if (timeout_expired(&t)) {
            kprintf("xhci: command %u timed out, controller disabled\n", (uint64_t)(control >> 10));
            hc->dead = 1;
            return -1;
        }
        _mm_pause();
    }
    if (slot)
        *slot = hc->cmd_slot;
    if (hc->cmd_cc != CC_SUCCESS) {
        kprintf("xhci: command %u failed, code %u\n", (uint64_t)(control >> 10), (uint64_t)hc->cmd_cc);
        return -1;
    }
    return 0;
}

/* Contexts. Input context: 0 = input control, 1 = slot, 1 + DCI = endpoint.
   Output (device) context: 0 = slot, DCI = endpoint. */
static uint32_t *in_ctx(struct usb_device *d, unsigned i)
{
    return (uint32_t *)(d->in_ctx + i * d->hc->ctx_size);
}

static uint32_t *out_ctx(struct usb_device *d, unsigned i)
{
    return (uint32_t *)(d->out_ctx + i * d->hc->ctx_size);
}

static unsigned ep_index(uint8_t ep_addr)
{
    return (ep_addr & 15u) * 2 + (ep_addr >> 7);
}

/* After a stall or error the endpoint is halted: reset it and move the
   dequeue pointer past the failed transfer. */
static int ep_reset(struct usb_device *d, unsigned dci)
{
    struct usb_ep *ep = &d->ep[dci];
    uint32_t ids = dci << 16 | (uint32_t)d->slot << 24;
    ep->busy = 0;
    if (command(d->hc, 0, TRB_RESET_EP << 10 | ids, NULL))
        return -1;
    return command(d->hc, ring_head(&ep->ring) | ep->ring.cycle, TRB_SET_DEQUEUE << 10 | ids, NULL);
}

static int ep_wait(struct usb_device *d, struct usb_ep *ep, unsigned ms)
{
    struct timeout t;
    timeout_start(&t, ms);
    for (;;) {
        handle_events(d->hc);
        if (!ep->busy)
            return 0;
        if (d->hc->dead || timeout_expired(&t)) {
            kprintf("usb: transfer timed out, device on port %u disabled\n", (uint64_t)d->port);
            d->dead = 1;
            return -1;
        }
        _mm_pause();
    }
}

/* Transfers */

int usb_control(struct usb_device *d, uint8_t type, uint8_t request, uint16_t value,
                uint16_t index, void *data, uint16_t length)
{
    struct usb_ep *ep = &d->ep[1];
    int in = type & 0x80;
    if (d->dead || length > PAGE_SIZE)
        return USB_ERROR;
    if (!in && length)
        memcpy(d->buf, data, length);
    uint64_t setup = type | (uint64_t)request << 8 | (uint64_t)value << 16 |
                     (uint64_t)index << 32 | (uint64_t)length << 48;
    ep->residual = 0;
    ep->data_trb = 0;
    ep->busy = 1;
    ring_push(&ep->ring, setup, 8,
              (TRB_SETUP << 10) | TRB_IDT | (length ? (in ? 3u : 2u) << 16 : 0));
    if (length)
        ep->data_trb = ring_push(&ep->ring, (uint64_t)d->buf, length,
                                 (TRB_DATA << 10) | TRB_ISP | (in ? 1u << 16 : 0));
    ep->last_trb = ring_push(&ep->ring, 0, 0,
                             (TRB_STATUS << 10) | TRB_IOC | (length && in ? 0 : 1u << 16));
    d->hc->db[d->slot] = 1;
    if (ep_wait(d, ep, 3000))
        return USB_ERROR;
    if (ep->cc != CC_SUCCESS && ep->cc != CC_SHORT) {
        ep_reset(d, 1);
        return ep->cc == CC_STALL ? USB_STALLED : USB_ERROR;
    }
    uint32_t got = ep->residual > length ? 0 : length - ep->residual;
    if (in && got)
        memcpy(data, d->buf, got);
    return (int)got;
}

int usb_submit(struct usb_device *d, uint8_t ep_addr, void *buf, uint32_t length)
{
    unsigned dci = ep_index(ep_addr);
    struct usb_ep *ep = &d->ep[dci];
    if (d->dead || !ep->ring.trb || ep->submitted || length > 65536)
        return USB_ERROR;
    ep->residual = 0;
    ep->length = length;
    ep->busy = 1;
    ep->submitted = 1;
    ep->data_trb = ep->last_trb =
        ring_push(&ep->ring, (uint64_t)buf, length, (TRB_NORMAL << 10) | TRB_ISP | TRB_IOC);
    d->hc->db[d->slot] = dci;
    return 0;
}

int usb_result(struct usb_device *d, uint8_t ep_addr)
{
    unsigned dci = ep_index(ep_addr);
    struct usb_ep *ep = &d->ep[dci];
    if (!ep->submitted)
        return USB_ERROR;
    if (ep->busy)
        return d->dead ? USB_ERROR : USB_PENDING;
    ep->submitted = 0;
    if (ep->cc != CC_SUCCESS && ep->cc != CC_SHORT) {
        int stalled = ep->cc == CC_STALL;
        if (ep_reset(d, dci) ||
            usb_control(d, 0x02, 1 /* CLEAR_FEATURE */, 0 /* ENDPOINT_HALT */, ep_addr, NULL, 0) < 0)
            return USB_ERROR;
        return stalled ? USB_STALLED : USB_ERROR;
    }
    return ep->residual > ep->length ? 0 : (int)(ep->length - ep->residual);
}

int usb_transfer(struct usb_device *d, uint8_t ep_addr, void *buf, uint32_t length, unsigned ms)
{
    if (usb_submit(d, ep_addr, buf, length))
        return USB_ERROR;
    if (ep_wait(d, &d->ep[ep_index(ep_addr)], ms))
        return USB_ERROR;
    return usb_result(d, ep_addr);
}

const uint8_t *usb_find_endpoint(const uint8_t *iface, const uint8_t *end, int type, int in)
{
    for (const uint8_t *p = iface + iface[0]; p + 7 <= end && p[0] >= 2; p += p[0])
        if (p[1] == 5 && (p[3] & 3) == type && (p[2] >> 7) == in)
            return p;
    return NULL;
}

/* Enumeration */

static int configure_endpoints(struct usb_device *d, const uint8_t *const *eps, int count,
                               const uint8_t *end)
{
    uint32_t *control = in_ctx(d, 0);
    unsigned max_dci = 1;
    memset(d->in_ctx, 0, PAGE_SIZE);
    control[1] = 1; /* slot context */
    for (int i = 0; i < count; i++) {
        const uint8_t *e = eps[i];
        unsigned addr = e[2], type = e[3] & 3u, in = addr >> 7, dci = ep_index((uint8_t)addr);
        unsigned wmax = e[4] | (unsigned)e[5] << 8, mps = wmax & 0x7FF, burst = 0, interval = 0;
        if (!(addr & 15))
            continue;
        if (d->speed >= 4 && e + e[0] + 3 <= end && e[e[0] + 1] == 0x30)
            burst = e[e[0] + 2]; /* SuperSpeed endpoint companion */
        else if (d->speed == 3 && type == 3)
            burst = (wmax >> 11) & 3;
        if (type == 3) {
            if (d->speed >= 3) {
                interval = e[6] ? e[6] - 1u : 0;
                if (interval > 15)
                    interval = 15;
            } else { /* frames (ms) -> 125 us * 2^interval */
                unsigned frames = e[6] ? e[6] : 1;
                interval = 3;
                while (interval < 10 && (1u << (interval + 1)) <= frames * 8)
                    interval++;
            }
        }
        struct usb_ep *ep = &d->ep[dci];
        if (!ep->ring.trb && ring_init(&ep->ring))
            return -1;
        uint32_t *c = in_ctx(d, dci + 1);
        uint64_t ring = ring_head(&ep->ring) | ep->ring.cycle;
        c[0] = interval << 16;
        c[1] = (3u << 1) | ((type + (in ? 4 : 0)) << 3) | (burst << 8) | (mps << 16);
        c[2] = (uint32_t)ring;
        c[3] = (uint32_t)(ring >> 32);
        c[4] = type == 3 ? 8 | (mps * (burst + 1)) << 16 : 1024;
        control[1] |= 1u << dci;
        if (dci > max_dci)
            max_dci = dci;
    }
    uint32_t *slot = in_ctx(d, 1);
    memcpy(slot, out_ctx(d, 0), d->hc->ctx_size);
    slot[0] = (slot[0] & ~(31u << 27)) | max_dci << 27;
    slot[3] = 0;
    return command(d->hc, (uint64_t)d->in_ctx, TRB_CONFIGURE_EP << 10 | (uint32_t)d->slot << 24, NULL);
}

static const uint8_t *interface_end(const uint8_t *iface, const uint8_t *end)
{
    const uint8_t *p = iface + iface[0];
    while (p + 2 <= end && p[0] >= 2 && p[1] != 4)
        p += p[0];
    return p < end ? p : end;
}

static void bind_drivers(struct usb_device *d)
{
    static const struct usb_driver *const all[] = { &usb_kbd_driver, &usb_storage_driver };
    const uint8_t *p = d->config, *end = d->config + d->config_len;
    const uint8_t *ifaces[4], *eps[30];
    const struct usb_driver *drivers[4], *current = NULL;
    int n = 0, ne = 0;

    for (; p + 2 <= end && p[0] >= 2 && p + p[0] <= end; p += p[0]) {
        if (p[1] == 4 && p[0] >= 9) {
            current = NULL;
            if (p[3] != 0 || n >= 4) /* alternate settings are not used */
                continue;
            for (size_t i = 0; i < sizeof(all) / sizeof(all[0]); i++) {
                if (all[i]->match(p)) {
                    current = all[i];
                    ifaces[n] = p;
                    drivers[n++] = current;
                    break;
                }
            }
        } else if (p[1] == 5 && p[0] >= 7 && current && ne < 30 && (p[3] & 3) >= 2) {
            eps[ne++] = p;
        }
    }
    if (!n)
        return;
    if (configure_endpoints(d, eps, ne, end) ||
        usb_control(d, 0x00, 9 /* SET_CONFIGURATION */, d->config[5], 0, NULL, 0) < 0) {
        kprintf("usb: port %u: configuration failed\n", (uint64_t)d->port);
        return;
    }
    for (int i = 0, k = 0; i < n; i++) {
        if (drivers[i]->start(d, ifaces[i], interface_end(ifaces[i], end)) == 0) {
            d->drivers[k++] = drivers[i]->name;
            if (drivers[i] == &usb_storage_driver)
                storage_found = 1;
        }
    }
}

static void read_product(struct usb_device *d)
{
    uint8_t s[255];
    unsigned index = d->desc[15];
    if (!index)
        return;
    int n = usb_control(d, 0x80, 6, (uint16_t)(0x300 | index), 0x0409, s, sizeof(s));
    if (n < 4 || s[1] != 3)
        return;
    if (n > s[0])
        n = s[0];
    unsigned o = 0;
    for (int i = 2; i + 1 < n && o + 1 < sizeof(d->product); i += 2)
        d->product[o++] = (char)(s[i + 1] || s[i] < 32 || s[i] > 126 ? '?' : s[i]);
    d->product[o] = 0;
}

static void setup_device(struct xhci *hc, unsigned port, unsigned speed)
{
    uint8_t slot;
    if (device_count >= MAX_DEVICES)
        return;
    if (command(hc, 0, TRB_ENABLE_SLOT << 10, &slot) || !slot || slot > hc->max_slots)
        return;

    struct usb_device *d = &devices[device_count];
    memset(d, 0, sizeof(*d));
    d->hc = hc;
    d->slot = slot;
    d->port = (uint8_t)port;
    d->speed = (uint8_t)speed;
    d->in_ctx = zalloc_page();
    d->out_ctx = zalloc_page();
    d->buf = zalloc_page();
    if (!d->in_ctx || !d->out_ctx || !d->buf || ring_init(&d->ep[1].ring))
        return;
    hc->dcbaa[slot] = (uint64_t)d->out_ctx;
    hc->slot_dev[slot] = d;
    device_count++;

    /* Default EP0 packet size by speed: 1 full, 2 low, 3 high, 4+ super speed. */
    unsigned mps = speed >= 4 ? 512 : speed == 3 ? 64 : 8;
    uint64_t ring = ring_head(&d->ep[1].ring) | 1;
    uint32_t *control = in_ctx(d, 0), *sc = in_ctx(d, 1), *ep0 = in_ctx(d, 2);
    control[1] = 3; /* slot and EP0 */
    sc[0] = 1u << 27 | speed << 20;
    sc[1] = port << 16;
    ep0[1] = 3u << 1 | 4u << 3 | mps << 16; /* 3 retries, control endpoint */
    ep0[2] = (uint32_t)ring;
    ep0[3] = (uint32_t)(ring >> 32);
    ep0[4] = 8;
    if (command(hc, (uint64_t)d->in_ctx, TRB_ADDRESS_DEVICE << 10 | (uint32_t)slot << 24, NULL)) {
        kprintf("usb: port %u: Address Device failed\n", (uint64_t)port);
        d->dead = 1;
        return;
    }
    usb_delay(2);

    if (usb_control(d, 0x80, 6, 0x100, 0, d->desc, 8) < 8) {
        kprintf("usb: port %u: no device descriptor\n", (uint64_t)port);
        d->dead = 1;
        return;
    }
    if (speed < 4 && d->desc[7] && d->desc[7] != mps) {
        ep0[1] = (ep0[1] & 0xFFFF) | (uint32_t)d->desc[7] << 16;
        control[0] = 0;
        control[1] = 2; /* EP0 only */
        if (command(hc, (uint64_t)d->in_ctx, TRB_EVALUATE << 10 | (uint32_t)slot << 24, NULL)) {
            d->dead = 1;
            return;
        }
    }
    uint8_t head[9];
    if (usb_control(d, 0x80, 6, 0x100, 0, d->desc, 18) < 18 ||
        usb_control(d, 0x80, 6, 0x200, 0, head, 9) < 9) {
        kprintf("usb: port %u: descriptors unreadable\n", (uint64_t)port);
        d->dead = 1;
        return;
    }
    uint16_t total = (uint16_t)(head[2] | head[3] << 8);
    if (total > PAGE_SIZE)
        total = PAGE_SIZE;
    d->config = kmalloc(total < 9 ? 9 : total);
    if (!d->config)
        return;
    int got = usb_control(d, 0x80, 6, 0x200, 0, d->config, total);
    if (got < 9)
        return;
    d->config_len = (uint16_t)got;
    read_product(d);

    if (d->desc[4] == 9) {
        kprintf("usb: port %u: hub found, hubs are not supported\n", (uint64_t)port);
        return;
    }
    bind_drivers(d);
    kprintf("usb: port %u: %x:%x %s%s%s\n", (uint64_t)port,
            (uint64_t)(d->desc[8] | d->desc[9] << 8), (uint64_t)(d->desc[10] | d->desc[11] << 8),
            d->product, d->drivers[0] ? " -> " : "", d->drivers[0] ? d->drivers[0] : "");
}

static int wait_port(volatile uint32_t *sc, uint32_t mask, unsigned ms)
{
    struct timeout t;
    timeout_start(&t, ms);
    while (!(*sc & mask))
        if (timeout_expired(&t))
            return -1;
    return 0;
}

static void port_attach(struct xhci *hc, unsigned port)
{
    volatile uint32_t *sc = (volatile uint32_t *)(hc->op + 0x400 + 0x10 * (port - 1));
    if (!(*sc & PORT_CCS))
        return;
    if (hc->port_major[port] >= 3) {
        /* USB 3: the link trains by itself; warm reset if it does not. */
        if (wait_port(sc, PORT_PED, 500)) {
            *sc = (*sc & PORT_KEEP) | PORT_WPR;
            wait_port(sc, PORT_WRC | PORT_PRC, 500);
            wait_port(sc, PORT_PED, 500);
        }
    } else {
        *sc = (*sc & PORT_KEEP) | PORT_PR;
        wait_port(sc, PORT_PRC, 500);
        usb_delay(20); /* reset recovery */
    }
    *sc = (*sc & PORT_KEEP) | PORT_CHANGES;
    if (!(*sc & PORT_PED)) {
        kprintf("usb: port %u: device does not come up\n", (uint64_t)port);
        return;
    }
    setup_device(hc, port, (*sc >> 10) & 15);
}

static int wait_reg(volatile uint8_t *base, uint32_t off, uint32_t mask, uint32_t want, unsigned ms)
{
    struct timeout t;
    timeout_start(&t, ms);
    while ((rd32(base, off) & mask) != want)
        if (timeout_expired(&t))
            return -1;
    return 0;
}

static void extended_caps(struct xhci *hc, uint32_t hcc1)
{
    uint32_t off = (hcc1 >> 16) * 4;
    while (off) {
        uint32_t v = rd32(hc->cap, off);
        if ((v & 0xFF) == 1) { /* USB legacy support: take over from the BIOS */
            hc->cap[off + 3] = 1; /* OS owned semaphore */
            if (wait_reg(hc->cap, off, 1u << 16, 0, 1000)) {
                kprintf("xhci: BIOS does not release the controller, taking it\n");
                wr32(hc->cap, off, (rd32(hc->cap, off) & ~(1u << 16)) | 1u << 24);
            }
            /* SMIs off, SMI status bits cleared */
            wr32(hc->cap, off + 4, (rd32(hc->cap, off + 4) & ~0xE011u) | 0xE0000000u);
        } else if ((v & 0xFF) == 2) { /* supported protocol: which ports are USB 2/3 */
            uint32_t ports = rd32(hc->cap, off + 8);
            unsigned first = ports & 0xFF, count = (ports >> 8) & 0xFF;
            for (unsigned p = first; p < first + count && p < 256; p++)
                hc->port_major[p] = (uint8_t)(v >> 24);
        }
        uint32_t next = (v >> 8) & 0xFF;
        off = next ? off + next * 4 : 0;
    }
}

static void controller_init(uint32_t pci)
{
    if (hc_count >= MAX_HC)
        return;
    uint32_t bar = pci_read(pci, 0x10);
    uint64_t base = bar & ~0xFull;
    if ((bar & 6) == 4)
        base |= (uint64_t)pci_read(pci, 0x14) << 32;
    if (!base)
        return;
    pci_write(pci, 0x04, (pci_read(pci, 0x04) & 0xFFFF) | 0x06); /* memory + bus master */

    /* Intel 7/8/9-series: route the shared ports from EHCI to xHCI. */
    uint32_t id = pci_read(pci, 0);
    uint32_t dev = id >> 16;
    if ((id & 0xFFFF) == 0x8086 &&
        (dev == 0x1E31 || dev == 0x8C31 || dev == 0x9C31 || dev == 0x8CB1 || dev == 0x9CB1)) {
        pci_write(pci, 0xD8, pci_read(pci, 0xDC)); /* USB 3 SuperSpeed enable */
        pci_write(pci, 0xD0, pci_read(pci, 0xD4)); /* USB 2 port routing */
    }

    struct xhci *hc = &hcs[hc_count];
    memset(hc, 0, sizeof(*hc));
    hc->pci = pci;
    hc->cap = (volatile uint8_t *)base;
    uint32_t caplen = rd32(hc->cap, 0) & 0xFF;
    uint32_t hcs1 = rd32(hc->cap, 4), hcs2 = rd32(hc->cap, 8), hcc1 = rd32(hc->cap, 0x10);
    hc->op = hc->cap + caplen;
    hc->db = (volatile uint32_t *)(hc->cap + (rd32(hc->cap, 0x14) & ~3u));
    hc->rt = hc->cap + (rd32(hc->cap, 0x18) & ~0x1Fu);
    hc->max_slots = hcs1 & 0xFF;
    hc->ports = hcs1 >> 24;
    hc->ctx_size = (hcc1 & 4) ? 64 : 32;
    extended_caps(hc, hcc1);

    /* Stop and reset. */
    wr32(hc->op, USBCMD, rd32(hc->op, USBCMD) & ~1u);
    if (wait_reg(hc->op, USBSTS, 1, 1, 100))
        kprintf("xhci: controller does not halt\n");
    wr32(hc->op, USBCMD, 2);
    usb_delay(2);
    if (wait_reg(hc->op, USBCMD, 2, 0, 1000) || wait_reg(hc->op, USBSTS, 1u << 11, 0, 1000)) {
        kprintf("xhci: reset failed\n");
        return;
    }
    if (!(rd32(hc->op, PAGESIZE) & 1)) {
        kprintf("xhci: 4 KiB pages not supported\n");
        return;
    }

    hc->dcbaa = zalloc_page();
    uint32_t *erst = zalloc_page();
    hc->events = zalloc_page();
    if (!hc->dcbaa || !erst || !hc->events || ring_init(&hc->cmd))
        return;
    unsigned scratch = ((hcs2 >> 27) & 0x1F) | ((hcs2 >> 16) & 0x3E0);
    if (scratch) {
        uint64_t *array = page_alloc((scratch * 8 + PAGE_SIZE - 1) / PAGE_SIZE);
        if (!array)
            return;
        for (unsigned i = 0; i < scratch; i++)
            if (!(array[i] = (uint64_t)zalloc_page()))
                return;
        hc->dcbaa[0] = (uint64_t)array;
    }
    hc->ev_cycle = 1;
    erst[0] = (uint32_t)(uint64_t)hc->events;
    erst[1] = (uint32_t)((uint64_t)hc->events >> 32);
    erst[2] = RING_TRBS;

    wr32(hc->op, CONFIG, (rd32(hc->op, CONFIG) & ~0xFFu) | hc->max_slots);
    wr64(hc->op, DCBAAP, (uint64_t)hc->dcbaa);
    wr64(hc->op, CRCR, ring_head(&hc->cmd) | 1);
    wr32(hc->rt, ERSTSZ, 1);
    wr64(hc->rt, ERDP, (uint64_t)hc->events);
    wr64(hc->rt, ERSTBA, (uint64_t)erst);
    wr32(hc->op, USBCMD, 1); /* run; interrupts stay off */
    if (wait_reg(hc->op, USBSTS, 1, 0, 1000)) {
        kprintf("xhci: controller does not start\n");
        return;
    }
    hc_count++;

    for (unsigned p = 1; p <= hc->ports; p++) {
        volatile uint32_t *sc = (volatile uint32_t *)(hc->op + 0x400 + 0x10 * (p - 1));
        if (!(*sc & PORT_PP))
            *sc = (*sc & PORT_KEEP) | PORT_PP;
    }
    usb_delay(300); /* power good, connect debounce, USB 3 link training */
    for (unsigned p = 1; p <= hc->ports && p < 256; p++)
        port_attach(hc, p);
}

void usb_init(void)
{
    pci_find(0x0C0330, controller_init);
    if (storage_found)
        disk_scan_partitions(); /* main.c scanned before USB disks existed */
}

void usb_poll(void)
{
    for (int i = 0; i < hc_count; i++)
        if (!hcs[i].dead)
            handle_events(&hcs[i]);
    usb_kbd_poll();
}

static const char *speed_name(unsigned speed)
{
    switch (speed) {
    case 1: return "12M ";
    case 2: return "1.5M";
    case 3: return "480M";
    case 4: return "5G  ";
    case 5: return "10G ";
    default: return "?   ";
    }
}

void usb_list(void)
{
    if (!hc_count)
        kprintf("no xHCI controller\n");
    for (int h = 0; h < hc_count; h++) {
        struct xhci *hc = &hcs[h];
        kprintf("xHCI at PCI %u:%u.%u, %u ports%s\n", (uint64_t)((hc->pci >> 16) & 0xFF),
                (uint64_t)((hc->pci >> 11) & 31), (uint64_t)((hc->pci >> 8) & 7),
                (uint64_t)hc->ports, hc->dead ? " (failed)" : "");
        for (int i = 0; i < device_count; i++) {
            struct usb_device *d = &devices[i];
            if (d->hc != hc)
                continue;
            unsigned cls = d->desc[4];
            if (!cls && d->config_len >= 18 && d->config[10] == 4)
                cls = d->config[14]; /* first interface */
            kprintf("  port %u  %s  %x:%x  class %x  %s  ", (uint64_t)d->port, speed_name(d->speed),
                    (uint64_t)(d->desc[8] | d->desc[9] << 8),
                    (uint64_t)(d->desc[10] | d->desc[11] << 8), (uint64_t)cls,
                    d->product[0] ? d->product : "-");
            if (d->dead)
                kprintf("[error]\n");
            else if (cls == 9)
                kprintf("[hub: not supported]\n");
            else if (!d->drivers[0])
                kprintf("[no driver]\n");
            else
                kprintf("[%s%s%s]\n", d->drivers[0], d->drivers[1] ? ", " : "",
                        d->drivers[1] ? d->drivers[1] : "");
        }
    }
    if (usb_kbd_reports())
        kprintf("USB keyboard reports received: %u\n", usb_kbd_reports());
}
