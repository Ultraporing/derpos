/* USB: xHCI host controller (xhci.c) and class drivers (usb_kbd.c,
   usb_storage.c). Everything is polled; no interrupts are used. */
#ifndef USB_H
#define USB_H

#include "kernel.h"

/* Results of usb_result/usb_transfer besides a byte count >= 0. */
#define USB_ERROR   (-1)
#define USB_PENDING (-2)
#define USB_STALLED (-3) /* endpoint was halted; halt is already cleared again */

struct usb_ring {
    volatile uint32_t *trb; /* one page of TRBs, the last one links back */
    unsigned index;
    uint32_t cycle;
};

struct usb_ep {
    struct usb_ring ring;  /* ring.trb == NULL: endpoint not configured */
    uint64_t data_trb, last_trb;
    uint32_t length, residual;
    volatile int busy;     /* transfer queued, completion event not seen yet */
    int submitted;         /* completion not yet collected by usb_result */
    uint8_t cc;            /* completion code */
};

struct xhci;
struct usb_device {
    struct xhci *hc;
    uint8_t slot, port, speed, dead;
    uint8_t *in_ctx, *out_ctx, *buf; /* one page each; buf: control transfer data */
    struct usb_ep ep[32];            /* by device context index, 1 = EP0 */
    uint8_t desc[18];                /* device descriptor */
    uint8_t *config;                 /* configuration descriptor with all sub-descriptors */
    uint16_t config_len;
    char product[48];
    const char *drivers[4];
};

struct usb_driver {
    const char *name;
    int (*match)(const uint8_t *iface); /* interface descriptor (alternate setting 0) */
    /* Called after the configuration is set. [iface, end) holds the interface
       and its class and endpoint descriptors. Returns 0 if the driver took it. */
    int (*start)(struct usb_device *d, const uint8_t *iface, const uint8_t *end);
};
extern const struct usb_driver usb_kbd_driver, usb_storage_driver;

/* xhci.c */
void usb_init(void);  /* finds controllers and devices, registers USB disks */
void usb_poll(void);  /* processes events; feeds the USB keyboards */
void usb_list(void);  /* lsusb */
void usb_delay(unsigned ms);
/* Control transfer on EP0, at most one page of data. Returns bytes transferred or < 0. */
int usb_control(struct usb_device *d, uint8_t type, uint8_t request, uint16_t value,
                uint16_t index, void *data, uint16_t length);
/* Bulk/interrupt transfers. buf must be physically contiguous and must not
   cross a 64 KiB boundary. usb_submit queues, usb_result collects. */
int usb_submit(struct usb_device *d, uint8_t ep_addr, void *buf, uint32_t length);
int usb_result(struct usb_device *d, uint8_t ep_addr);
int usb_transfer(struct usb_device *d, uint8_t ep_addr, void *buf, uint32_t length, unsigned ms);
/* First endpoint descriptor of the given transfer type (2 bulk, 3 interrupt) and direction. */
const uint8_t *usb_find_endpoint(const uint8_t *iface, const uint8_t *end, int type, int in);

/* usb_kbd.c */
void usb_kbd_poll(void);
int usb_kbd_getc(void); /* -1 if nothing typed */
uint64_t usb_kbd_reports(void);

#endif
