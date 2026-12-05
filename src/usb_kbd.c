/* USB HID boot keyboard, German (QWERTZ) layout. Characters are CP437 as in
   keyboard.c. No key repeat. The interrupt IN endpoint is polled through one
   queued Normal TRB that is queued again after every report. */
#include "usb.h"

#define MAX_KBD 4

/* HID usages 0x04..0x38 */
static const char normal[54] =
    "abcdefghijklmnopqrstuvwxzy" "1234567890" "\n\x1b\b\t " "\xE1'\x81+##\x94\x84^,.-";
static const char shifted[54] =
    "ABCDEFGHIJKLMNOPQRSTUVWXZY" "!\"\x15$%&/()=" "\n\x1b\b\t " "?`\x9A*''\x99\x8E\xF8;:_";

struct kbd {
    struct usb_device *dev;
    uint8_t ep, length, errors;
    uint8_t *report; /* DMA buffer */
    uint8_t last[8];
};
static struct kbd kbds[MAX_KBD];
static int kbd_count;
static uint8_t *report_page;
static uint64_t reports;
static int caps_lock;

static char buffer[64];
static unsigned head, tail;

static void push(char c)
{
    unsigned next = (head + 1) % sizeof(buffer);
    if (c && next != tail) {
        buffer[head] = c;
        head = next;
    }
}

static char altgr_char(uint8_t usage)
{
    switch (usage) {
    case 0x14: return '@';     /* Q */
    case 0x10: return '\xE6';  /* M: micro sign */
    case 0x1F: return '\xFD';  /* 2: superscript two */
    case 0x24: return '{';     /* 7 */
    case 0x25: return '[';     /* 8 */
    case 0x26: return ']';     /* 9 */
    case 0x27: return '}';     /* 0 */
    case 0x2D: return '\\';    /* sharp s */
    case 0x30: return '~';     /* + */
    case 0x64: return '|';     /* < */
    default: return 0;         /* the euro sign and superscript three are not in CP437 */
    }
}

static void key_down(uint8_t usage, uint8_t mods)
{
    int shift = (mods & 0x22) != 0;
    int altgr = (mods & 0x40) || ((mods & 0x11) && (mods & 0x04)); /* right Alt or Ctrl+Alt */

    if (usage == 0x39) { /* caps lock */
        caps_lock = !caps_lock;
        return;
    }
    if (altgr) {
        push(altgr_char(usage));
        return;
    }
    if (usage >= 0x04 && usage <= 0x38) {
        int letter = usage <= 0x1D || usage == 0x2F || usage == 0x33 || usage == 0x34;
        if (letter && caps_lock)
            shift = !shift;
        push(shift ? shifted[usage - 4] : normal[usage - 4]);
    } else if (usage == 0x64) { /* key left of Y */
        push(shift ? '>' : '<');
    } else if (usage >= 0x54 && usage <= 0x63) { /* keypad, Num Lock assumed on */
        push("/*-+\n1234567890,"[usage - 0x54]);
    }
}

static void process(struct kbd *k, int length)
{
    const uint8_t *r = k->report;
    if (length < 8)
        return;
    reports++;
    if (r[2] == 1) /* phantom state: too many keys */
        return;
    for (int i = 2; i < 8; i++) {
        int seen = 0;
        if (r[i] < 4)
            continue;
        for (int j = 2; j < 8; j++)
            if (k->last[j] == r[i])
                seen = 1;
        if (!seen)
            key_down(r[i], r[0]);
    }
    memcpy(k->last, r, 8);
}

void usb_kbd_poll(void)
{
    for (int i = 0; i < kbd_count; i++) {
        struct kbd *k = &kbds[i];
        if (k->errors >= 3)
            continue;
        int r = usb_result(k->dev, k->ep);
        if (r == USB_PENDING)
            continue;
        if (r >= 0) {
            k->errors = 0;
            process(k, r);
        } else if (++k->errors >= 3) {
            kprintf("usb keyboard: too many errors, ignored from now on\n");
            continue;
        }
        if (usb_submit(k->dev, k->ep, k->report, k->length))
            k->errors = 3;
    }
}

int usb_kbd_getc(void)
{
    if (head == tail)
        return -1;
    unsigned char c = (unsigned char)buffer[tail];
    tail = (tail + 1) % sizeof(buffer);
    return c;
}

uint64_t usb_kbd_reports(void)
{
    return reports;
}

static int kbd_match(const uint8_t *iface)
{
    return iface[5] == 3 && iface[6] == 1 && iface[7] == 1; /* HID, boot, keyboard */
}

static int kbd_start(struct usb_device *d, const uint8_t *iface, const uint8_t *end)
{
    const uint8_t *ep = usb_find_endpoint(iface, end, 3, 1);
    if (!ep || kbd_count >= MAX_KBD)
        return -1;
    if (!report_page && !(report_page = page_alloc(1)))
        return -1;
    struct kbd *k = &kbds[kbd_count];
    unsigned mps = (ep[4] | (unsigned)ep[5] << 8) & 0x7FF;
    k->dev = d;
    k->ep = ep[2];
    k->length = (uint8_t)(mps < 8 ? 8 : mps > 64 ? 64 : mps);
    k->report = report_page + kbd_count * 64;
    memset(k->last, 0, sizeof(k->last));
    usb_control(d, 0x21, 0x0B /* SET_PROTOCOL */, 0 /* boot */, iface[2], NULL, 0);
    usb_control(d, 0x21, 0x0A /* SET_IDLE */, 0 /* only on change */, iface[2], NULL, 0);
    if (usb_submit(d, k->ep, k->report, k->length))
        return -1;
    kbd_count++;
    return 0;
}

const struct usb_driver usb_kbd_driver = { "keyboard", kbd_match, kbd_start };
