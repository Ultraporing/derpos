#include "kernel.h"

#define COM1 0x3F8

void serial_init(void)
{
    __outbyte(COM1 + 1, 0x00); /* no interrupts */
    __outbyte(COM1 + 3, 0x80); /* DLAB on */
    __outbyte(COM1 + 0, 0x01); /* divisor low: 115200 baud */
    __outbyte(COM1 + 1, 0x00); /* divisor high */
    __outbyte(COM1 + 3, 0x03); /* 8N1, DLAB off */
    __outbyte(COM1 + 2, 0xC7); /* FIFO on */
    __outbyte(COM1 + 4, 0x03); /* DTR, RTS */
}

void serial_putc(char c)
{
    /* Bounded wait so a missing UART cannot hang the kernel. */
    for (int i = 0; i < 100000 && !(__inbyte(COM1 + 5) & 0x20); i++)
        ;
    __outbyte(COM1, (unsigned char)c);
}

int serial_getc(void)
{
    unsigned char status = __inbyte(COM1 + 5);
    if (status == 0xFF || !(status & 0x01))
        return -1;
    return __inbyte(COM1);
}
