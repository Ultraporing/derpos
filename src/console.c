/* Framebuffer text console. Once memory is up, everything is drawn into a
   RAM back buffer and copied to the framebuffer; VRAM is never read (reads
   from write-combined or uncached VRAM are very slow on real hardware). */
#include "kernel.h"
#include "font.h"

static volatile uint32_t *fb;
static uint32_t *back;              /* NULL until console_enable_backbuffer */
static uint32_t *canvas, pitch;     /* where drawing goes: back or fb */
static uint32_t width, height, stride, cols, rows, cx, cy;
static int bgr = 1;
static uint32_t fg_px, bg_px;

static const uint32_t palette[16] = { /* 0xRRGGBB, VGA colors */
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA,
    0x555555, 0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
};

static uint32_t to_pixel(uint32_t rgb)
{
    if (bgr)
        return rgb;
    return ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF);
}

/* Copies a rectangle of the back buffer to the framebuffer. */
static void flush(uint32_t x0, uint32_t y0, uint32_t w, uint32_t h)
{
    if (!back)
        return;
    for (uint32_t y = y0; y < y0 + h; y++)
        memcpy((void *)(fb + (size_t)y * stride + x0), back + (size_t)y * width + x0, (size_t)w * 4);
}

static void fill_rows(uint32_t y0, uint32_t y1, uint32_t px)
{
    for (uint32_t y = y0; y < y1; y++) {
        uint32_t *line = canvas + (size_t)y * pitch;
        for (uint32_t x = 0; x < width; x++)
            line[x] = px;
    }
    flush(0, y0, width, y1 - y0);
}

static void draw_glyph(uint32_t col, uint32_t row, unsigned char c)
{
    for (uint32_t y = 0; y < 16; y++) {
        uint32_t *line = canvas + (size_t)(row * 16 + y) * pitch + col * 8;
        for (uint32_t x = 0; x < 8; x++)
            line[x] = (font8x16[c][y] & (0x80 >> x)) ? fg_px : bg_px;
    }
    flush(col * 8, row * 16, 8, 16);
}

static void draw_cursor(uint32_t px)
{
    if (!fb)
        return;
    for (uint32_t y = 14; y < 16; y++)
        for (uint32_t x = 0; x < 8; x++)
            canvas[(size_t)(cy * 16 + y) * pitch + cx * 8 + x] = px;
    flush(cx * 8, cy * 16 + 14, 8, 2);
}

void console_set_color(int fg, int bg)
{
    fg_px = to_pixel(palette[fg & 15]);
    bg_px = to_pixel(palette[bg & 15]);
}

void console_clear(void)
{
    cx = cy = 0;
    if (!fb)
        return;
    fill_rows(0, height, bg_px);
    draw_cursor(fg_px);
}

void console_init(const EFI_GOP_MODE *mode)
{
    fb = (volatile uint32_t *)mode->FrameBufferBase;
    canvas = (uint32_t *)fb;
    width = mode->Info->HorizontalResolution;
    height = mode->Info->VerticalResolution;
    stride = mode->Info->PixelsPerScanLine;
    pitch = stride;
    bgr = mode->Info->PixelFormat != 0;
    cols = width / 8;
    rows = height / 16;
    console_set_color(COLOR_LIGHT_GREY, COLOR_BLACK);
    console_clear();
}

void console_enable_backbuffer(void)
{
    if (!fb || back)
        return;
    size_t bytes = (size_t)width * height * 4;
    uint32_t *b = page_alloc((bytes + PAGE_SIZE - 1) / PAGE_SIZE);
    if (!b)
        return;
    /* The screen cannot be read back, so text drawn so far stays in VRAM
       only and disappears with the first scroll. Usually nothing is there. */
    uint32_t saved_bg = bg_px;
    bg_px = to_pixel(palette[COLOR_BLACK]);
    for (size_t i = 0; i < bytes / 4; i++)
        b[i] = bg_px;
    bg_px = saved_bg;
    back = b;
    canvas = b;
    pitch = width;
    draw_cursor(fg_px);
}

static void newline(void)
{
    cx = 0;
    if (++cy < rows)
        return;
    cy = rows - 1;
    if (!back) { /* no back buffer yet: start over at the top, never read VRAM */
        console_clear();
        return;
    }
    /* Scroll in RAM (forward copy, destination below source), then blit. */
    __movsb((unsigned char *)back, (const unsigned char *)(back + (size_t)16 * width),
            (size_t)(rows - 1) * 16 * width * 4);
    uint32_t *line = back + (size_t)(rows - 1) * 16 * width;
    for (size_t i = 0; i < (size_t)16 * width; i++)
        line[i] = bg_px;
    flush(0, 0, width, rows * 16);
}


void console_putc(char c)
{
    if (c == '\n')
        serial_putc('\r');
    serial_putc(c);
    if (c == '\b') { /* erase on the serial terminal too */
        serial_putc(' ');
        serial_putc('\b');
    }
    if (!fb)
        return;

    draw_cursor(bg_px);
    if (c == '\n') {
        newline();
    } else if (c == '\b') {
        if (cx > 0) {
            cx--;
        } else if (cy > 0) {
            cy--;
            cx = cols - 1;
        }
        draw_glyph(cx, cy, ' ');
    } else {
        draw_glyph(cx, cy, (unsigned char)c);
        if (++cx >= cols)
            newline();
    }
    draw_cursor(fg_px);
}

static void print_number(uint64_t value, unsigned base, int min_digits)
{
    char buf[24];
    int n = 0;
    do {
        buf[n++] = "0123456789abcdef"[value % base];
        value /= base;
    } while (value || n < min_digits);
    while (n)
        console_putc(buf[--n]);
}

void kprintf(const char *fmt, ...)
{
    va_list args;
    va_start(args, fmt);
    for (; *fmt; fmt++) {
        if (*fmt != '%') {
            console_putc(*fmt);
            continue;
        }
        switch (*++fmt) {
        case 's': {
            const char *s = va_arg(args, const char *);
            while (*s)
                console_putc(*s++);
            break;
        }
        case 'c': console_putc((char)va_arg(args, int)); break;
        case 'u': print_number(va_arg(args, uint64_t), 10, 1); break;
        case 'x': print_number(va_arg(args, uint64_t), 16, 1); break;
        case 'p': print_number(va_arg(args, uint64_t), 16, 16); break;
        case '%': console_putc('%'); break;
        default: va_end(args); return;
        }
    }
    va_end(args);
}
