/* UEFI entry point. The EFI application is the kernel itself. */
#include "storage.h"

#define KERNEL_STACK_PAGES 64 /* 256 KiB */

static __declspec(align(8)) uint8_t memory_map[64 * 1024];
static UINTN map_size, map_desc_size;
static uint64_t fb_base, fb_size;
static uint32_t fb_width, fb_height;
static EFI_RUNTIME_SERVICES *runtime;

static EFI_STATUS fail(EFI_SYSTEM_TABLE *st, CHAR16 *message, EFI_STATUS status)
{
    st->ConOut->OutputString(st->ConOut, message);
    return status;
}

/* Runs on the kernel's own stack. Nothing in boot services memory (the
   firmware's stack, page tables, GOP structures) may be used from here. */
static void kernel_main(void)
{
    paging_init(memory_map, map_size, map_desc_size, fb_base, fb_size);
    memory_reclaim_boot_services(memory_map, map_size, map_desc_size);
    console_enable_backbuffer();
    apic_init();
    keyboard_init();
    _enable();
    ahci_init();
    nvme_init();
    disk_scan_partitions();

    console_set_color(COLOR_WHITE, COLOR_BLUE);
    kprintf(" DerpOS 0.2 (x86-64, UEFI) \n");
    console_set_color(COLOR_LIGHT_GREY, COLOR_BLACK);
    kprintf("Framebuffer %ux%u, %u MiB RAM available. Type 'help'.\n\n",
            (uint64_t)fb_width, (uint64_t)fb_height, memory_total_pages() / 256);
    shell_run(runtime);
}

EFI_STATUS efi_main(EFI_HANDLE image, EFI_SYSTEM_TABLE *st)
{
    EFI_BOOT_SERVICES *bs = st->BootServices;
    EFI_GUID gop_guid = EFI_GOP_GUID;
    EFI_GOP *gop = NULL;
    EFI_STATUS status;
    UINTN key;
    UINT32 desc_version;

    status = bs->LocateProtocol(&gop_guid, NULL, (void **)&gop);
    if (EFI_ERROR(status) || gop->Mode->Info->PixelFormat > 1)
        return fail(st, L"DerpOS: no usable graphics framebuffer\r\n", 0x8000000000000003ull);
    fb_base = gop->Mode->FrameBufferBase;
    fb_size = gop->Mode->FrameBufferSize;
    fb_width = gop->Mode->Info->HorizontalResolution;
    fb_height = gop->Mode->Info->VerticalResolution;
    runtime = st->RuntimeServices;

    acpi_init(st); /* reads the EFI configuration table */

    /* The map key can go stale, so retry a few times. */
    for (int attempt = 0;; attempt++) {
        map_size = sizeof(memory_map);
        status = bs->GetMemoryMap(&map_size, memory_map, &key, &map_desc_size, &desc_version);
        if (EFI_ERROR(status))
            return fail(st, L"DerpOS: GetMemoryMap failed\r\n", status);
        status = bs->ExitBootServices(image, key);
        if (!EFI_ERROR(status))
            break;
        if (attempt >= 3)
            return status;
    }

    /* From here on the machine is ours. */
    _disable();
    serial_init();
    console_init(gop->Mode);
    cpu_init();
    memory_init(memory_map, map_size, map_desc_size);
    uint8_t *stack = page_alloc(KERNEL_STACK_PAGES);
    if (!stack) {
        kprintf("DerpOS: no memory for the kernel stack\n");
        for (;;)
            __halt();
    }
    call_on_stack(kernel_main, stack + KERNEL_STACK_PAGES * PAGE_SIZE);
    return EFI_SUCCESS;
}
