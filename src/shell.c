#include "kernel.h"
#include "usb.h"

static EFI_RUNTIME_SERVICES *runtime;

static int read_char(void)
{
    for (;;) {
        usb_poll();
        int c = keyboard_getc();
        if (c < 0)
            c = usb_kbd_getc();
        if (c < 0)
            c = serial_getc();
        if (c >= 0)
            return c;
        __halt(); /* woken at the latest by the next timer tick */
    }
}

static void read_line(char *line, size_t size)
{
    size_t n = 0;
    for (;;) {
        int c = read_char();
        if (c == '\r' || c == '\n')
            break;
        if (c == '\b' || c == 127) {
            if (n) {
                n--;
                console_putc('\b');
            }
        } else if (c >= 32 && n + 1 < size) {
            line[n++] = (char)c;
            console_putc((char)c);
        }
    }
    line[n] = 0;
    console_putc('\n');
}

static void memtest(void)
{
    uint64_t before = memory_free_pages();
    void *pages = page_alloc(16);
    char *a = kmalloc(100), *b = kmalloc(5000);
    int ok = pages && a && b && a != b;
    if (ok) {
        memset(pages, 0xAA, 16 * PAGE_SIZE);
        memset(a, 1, 100);
        memset(b, 2, 5000);
        ok = a[99] == 1 && b[0] == 2;
    }
    kfree(a);
    kfree(b);
    page_free(pages, pages ? 16 : 0);
    char *c = kmalloc(5000); /* freed blocks must be merged and reused */
    ok = ok && c == a && memory_free_pages() == before;
    kfree(c);
    kprintf("memtest: %s\n", ok ? "OK" : "FAILED");
}

static void execute(char *line)
{
    char *args = line;
    while (*args && *args != ' ')
        args++;
    if (*args)
        *args++ = 0;

    if (!*line) {
        return;
    } else if (!strcmp(line, "help")) {
        kprintf("help      this text\n"
                "clear     clear the screen\n"
                "echo ..   print text\n"
                "mem       memory usage\n"
                "memtest   test page allocator and heap\n"
                "uptime    time since boot\n"
                "int3      test the breakpoint handler\n"
                "crash     trigger an invalid opcode (halts)\n"
                "reboot    restart the machine\n"
                "shutdown  power off\n"
                "lspci     PCI devices\n"
                "lsusb     USB devices\n"
                "lsblk     disks and partitions\n"
                "mount <v> [-w]  mount DerpFS/FAT32/ext4/NTFS (read-only unless -w), umount\n"
                "mkfs <v> [--force]  format a partition as DerpFS (native, crash-safe)\n"
                "ls cd pwd cat cp mkdir rm, write <file> <text>\n");
    } else if (!strcmp(line, "clear")) {
        console_clear();
    } else if (!strcmp(line, "echo")) {
        kprintf("%s\n", args);
    } else if (!strcmp(line, "mem")) {
        kprintf("%u MiB free of %u MiB\n",
                memory_free_pages() / 256, memory_total_pages() / 256);
    } else if (!strcmp(line, "memtest")) {
        memtest();
    } else if (!strcmp(line, "uptime")) {
        kprintf("%u s (%u ticks)\n", timer_ticks() / TIMER_HZ, timer_ticks());
    } else if (!strcmp(line, "int3")) {
        __debugbreak();
        kprintf("returned from breakpoint\n");
    } else if (!strcmp(line, "crash")) {
        __ud2();
    } else if (!strcmp(line, "reboot")) {
        runtime->ResetSystem(EfiResetCold, EFI_SUCCESS, 0, NULL);
    } else if (!strcmp(line, "shutdown")) {
        runtime->ResetSystem(EfiResetShutdown, EFI_SUCCESS, 0, NULL);
    } else if (!strcmp(line, "lsusb")) {
        usb_list();
    } else if (!files_command(line, args)) {
        kprintf("unknown command: %s (try 'help')\n", line);
    }
}

void shell_run(EFI_RUNTIME_SERVICES *rt)
{
    char line[128];
    runtime = rt;
    usb_init();
    for (;;) {
        console_set_color(COLOR_LIGHT_GREEN, COLOR_BLACK);
        kprintf("derp> ");
        console_set_color(COLOR_LIGHT_GREY, COLOR_BLACK);
        read_line(line, sizeof(line) - 1); /* 'write' appends a newline */
        execute(line);
    }
}
