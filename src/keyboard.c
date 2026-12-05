/* PS/2 keyboard, scancode set 1, German (QWERTZ) layout. Characters are CP437. */
#include "kernel.h"

/* Index = scancode 0x00..0x39 */
static const char normal[58] = {
    0, 27, '1','2','3','4','5','6','7','8','9','0', '\xE1', '\'', '\b', '\t',
    'q','w','e','r','t','z','u','i','o','p', '\x81', '+', '\n', 0,
    'a','s','d','f','g','h','j','k','l', '\x94', '\x84', '^', 0, '#',
    'y','x','c','v','b','n','m', ',', '.', '-', 0, '*', 0, ' ',
};
static const char shifted[58] = {
    0, 27, '!','"', '\x15', '$','%','&','/','(',')','=', '?', '`', '\b', '\t',
    'Q','W','E','R','T','Z','U','I','O','P', '\x9A', '*', '\n', 0,
    'A','S','D','F','G','H','J','K','L', '\x99', '\x8E', '\xF8', 0, '\'',
    'Y','X','C','V','B','N','M', ';', ':', '_', 0, '*', 0, ' ',
};

static volatile char buffer[128];
static volatile unsigned head, tail;
static int shift_left, shift_right, extended;

static void push(char c)
{
    unsigned next = (head + 1) % sizeof(buffer);
    if (c && next != tail) {
        buffer[head] = c;
        head = next;
    }
}

void keyboard_irq(void)
{
    uint8_t code = __inbyte(0x60);
    if (code == 0xE0) {
        extended = 1;
        return;
    }
    int released = code & 0x80;
    code &= 0x7F;
    if (extended) { /* of the extended keys only keypad Enter and keypad / */
        extended = 0;
        if (!released && code == 0x1C)
            push('\n');
        if (!released && code == 0x35)
            push('/');
        return;
    }
    if (code == 0x2A) { shift_left = !released; return; }
    if (code == 0x36) { shift_right = !released; return; }
    if (released)
        return;

    int shift = shift_left || shift_right;
    if (code < sizeof(normal))
        push(shift ? shifted[code] : normal[code]);
    else if (code == 0x56) /* key left of Y */
        push(shift ? '>' : '<');
}

int keyboard_getc(void)
{
    if (head == tail)
        return -1;
    unsigned char c = (unsigned char)buffer[tail];
    tail = (tail + 1) % sizeof(buffer);
    return c;
}

static void wait_write(void)
{
    for (int i = 0; i < 100000 && (__inbyte(0x64) & 2); i++)
        ;
}

void keyboard_init(void)
{
    /* Modern machines may have no i8042 at all (FADT IAPC_BOOT_ARCH) */
    if (!acpi_has_8042() || __inbyte(0x64) == 0xFF)
        return;

    wait_write();
    __outbyte(0x64, 0xAD);      /* disable first port while configuring */
    for (int i = 0; i < 32 && (__inbyte(0x64) & 1); i++)
        __inbyte(0x60);         /* drop stale input */
    wait_write();
    __outbyte(0x64, 0x20);      /* read controller config */
    for (int i = 0; i < 100000 && !(__inbyte(0x64) & 1); i++)
        ;
    uint8_t config = __inbyte(0x60);
    config |= 0x01 | 0x40;      /* IRQ1 on, translate to scancode set 1 */
    config &= (uint8_t)~0x10;   /* keyboard clock on */
    wait_write();
    __outbyte(0x64, 0x60);
    wait_write();
    __outbyte(0x60, config);

    irq_set_handler(VEC_KEYBOARD, keyboard_irq);
    if (irq_route_isa(1, VEC_KEYBOARD))
        return;
    wait_write();
    __outbyte(0x64, 0xAE);      /* enable first port */
    /* IRQ1 is edge triggered: a byte already waiting would never raise it. */
    for (int i = 0; i < 32 && (__inbyte(0x64) & 1); i++)
        __inbyte(0x60);
}
