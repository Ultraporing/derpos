/* AHCI (SATA) driver: polled, one command at a time, via a bounce buffer. */
#include "storage.h"

#define BOUNCE_SECTORS 128
#define MAX_DRIVES 8

/* HBA registers, as dword indices */
#define HBA_CAP  0
#define HBA_GHC  1
#define HBA_PI   3
#define HBA_CAP2 9
#define HBA_BOHC 10
/* Port registers, as dword indices */
#define P_CLB  0
#define P_CLBU 1
#define P_FB   2
#define P_FBU  3
#define P_IS   4
#define P_CMD  6
#define P_TFD  8
#define P_SIG  9
#define P_SSTS 10
#define P_SERR 12
#define P_CI   14

struct drive {
    struct disk disk;
    volatile uint32_t *port;
    uint8_t *page;   /* +0 command list, +1024 received FIS, +2048 command table */
    uint8_t *bounce;
    int dead;
};
static struct drive drives[MAX_DRIVES];
static int drive_count;

static int wait_clear(volatile uint32_t *reg, uint32_t mask, unsigned seconds)
{
    uint64_t end = timer_ticks() + seconds * TIMER_HZ;
    while (*reg & mask) {
        if (timer_ticks() > end)
            return -1;
        _mm_pause();
    }
    return 0;
}

static int command(struct drive *d, uint8_t cmd, uint64_t lba, uint32_t count,
                   uint32_t bytes, int is_write)
{
    volatile uint32_t *p = d->port;
    uint32_t *header = (uint32_t *)d->page;
    uint8_t *table = d->page + 2048;
    uint64_t table_addr = (uint64_t)table, buf_addr = (uint64_t)d->bounce;

    /* After a timeout the controller may still own the buffers: stop using it. */
    if (d->dead || wait_clear(&p[P_TFD], 0x88, 5))
        return -1;

    memset(table, 0, 256);
    table[0] = 0x27; /* register FIS, host to device */
    table[1] = 0x80; /* command */
    table[2] = cmd;
    table[4] = (uint8_t)lba;
    table[5] = (uint8_t)(lba >> 8);
    table[6] = (uint8_t)(lba >> 16);
    table[7] = 0x40; /* LBA mode */
    table[8] = (uint8_t)(lba >> 24);
    table[9] = (uint8_t)(lba >> 32);
    table[10] = (uint8_t)(lba >> 40);
    table[12] = (uint8_t)count;
    table[13] = (uint8_t)(count >> 8);

    uint32_t *prd = (uint32_t *)(table + 0x80);
    prd[0] = (uint32_t)buf_addr;
    prd[1] = (uint32_t)(buf_addr >> 32);
    prd[3] = bytes ? bytes - 1 : 0;

    header[0] = 5 | (is_write ? 0x40 : 0) | ((bytes ? 1u : 0u) << 16);
    header[1] = 0;
    header[2] = (uint32_t)table_addr;
    header[3] = (uint32_t)(table_addr >> 32);

    p[P_IS] = 0xFFFFFFFF;
    _ReadWriteBarrier();
    p[P_CI] = 1;

    uint64_t end = timer_ticks() + 10 * TIMER_HZ;
    while (p[P_CI] & 1) {
        if (p[P_IS] & 0x40000000) /* task file error */
            break;
        if (timer_ticks() > end)
            break;
        _mm_pause();
    }
    if ((p[P_CI] & 1) || (p[P_TFD] & 0x21) || (p[P_IS] & 0x78000000)) {
        d->dead = 1;
        kprintf("ahci: command %x failed at LBA %u, drive disabled\n", (uint64_t)cmd, lba);
        return -1;
    }
    return 0;
}

static int ahci_read(struct disk *disk, uint64_t lba, uint32_t count, void *buf)
{
    struct drive *d = disk->ctx;
    uint8_t *out = buf;
    if (lba >= disk->sectors || count > disk->sectors - lba)
        return -1;
    while (count) {
        uint32_t n = count < BOUNCE_SECTORS ? count : BOUNCE_SECTORS;
        if (command(d, 0x25 /* READ DMA EXT */, lba, n, n * SECTOR_SIZE, 0))
            return -1;
        memcpy(out, d->bounce, (size_t)n * SECTOR_SIZE);
        out += (size_t)n * SECTOR_SIZE;
        lba += n;
        count -= n;
    }
    return 0;
}

static int ahci_write(struct disk *disk, uint64_t lba, uint32_t count, const void *buf)
{
    struct drive *d = disk->ctx;
    const uint8_t *in = buf;
    if (lba >= disk->sectors || count > disk->sectors - lba)
        return -1;
    while (count) {
        uint32_t n = count < BOUNCE_SECTORS ? count : BOUNCE_SECTORS;
        memcpy(d->bounce, in, (size_t)n * SECTOR_SIZE);
        if (command(d, 0x35 /* WRITE DMA EXT */, lba, n, n * SECTOR_SIZE, 1))
            return -1;
        in += (size_t)n * SECTOR_SIZE;
        lba += n;
        count -= n;
    }
    return command(d, 0xEA /* FLUSH CACHE EXT */, 0, 0, 0, 0);
}

static void port_init(volatile uint32_t *p, int addresses_64bit)
{
    if (drive_count >= MAX_DRIVES)
        return;
    if ((p[P_SSTS] & 0x0F) != 3) /* no device present */
        return;

    p[P_CMD] &= ~0x01u; /* ST off */
    if (wait_clear(&p[P_CMD], 0x8000, 1))
        return;
    p[P_CMD] &= ~0x10u; /* FIS receive off */
    if (wait_clear(&p[P_CMD], 0x4000, 1))
        return;

    struct drive *d = &drives[drive_count];
    d->port = p;
    d->page = page_alloc(1);
    d->bounce = page_alloc(BOUNCE_SECTORS * SECTOR_SIZE / PAGE_SIZE);
    if (!d->page || !d->bounce)
        return;
    if (!addresses_64bit &&
        ((uint64_t)d->page >> 32 || ((uint64_t)d->bounce + BOUNCE_SECTORS * SECTOR_SIZE) >> 32))
        return;
    memset(d->page, 0, PAGE_SIZE);

    p[P_CLB] = (uint32_t)(uint64_t)d->page;
    p[P_CLBU] = (uint32_t)((uint64_t)d->page >> 32);
    p[P_FB] = (uint32_t)((uint64_t)d->page + 1024);
    p[P_FBU] = (uint32_t)(((uint64_t)d->page + 1024) >> 32);
    p[P_SERR] = 0xFFFFFFFF;
    p[P_CMD] |= 0x10;
    p[P_CMD] |= 0x01;

    /* The signature is only valid once FIS receive is on and the device is ready. */
    uint64_t end = timer_ticks() + TIMER_HZ;
    while ((p[P_SIG] == 0xFFFFFFFF || (p[P_TFD] & 0x80)) && timer_ticks() < end)
        _mm_pause();
    if (p[P_SIG] != 0x00000101 || /* SATA disks only, no ATAPI */
        command(d, 0xEC /* IDENTIFY */, 0, 0, SECTOR_SIZE, 0)) {
        p[P_CMD] &= ~0x11u;
        if (!wait_clear(&p[P_CMD], 0xC000, 1)) {
            page_free(d->page, 1);
            page_free(d->bounce, BOUNCE_SECTORS * SECTOR_SIZE / PAGE_SIZE);
        }
        return;
    }
    const uint16_t *id = (const uint16_t *)d->bounce;
    if ((id[106] & 0xD000) == 0x5000) {
        kprintf("ahci: drive without 512 byte sectors ignored\n");
        return;
    }
    if (!(id[83] & 0x0400)) /* no LBA48 */
        return;

    d->disk.sectors = *(const uint64_t *)(id + 100);
    d->disk.read = ahci_read;
    d->disk.write = ahci_write;
    d->disk.ctx = d;
    drive_count++;
    disk_register(&d->disk);
}

static void controller_init(uint32_t pci)
{
    uint32_t bar = pci_read(pci, 0x24) & ~0xFu;
    if (!bar)
        return;
    pci_write(pci, 0x04, (pci_read(pci, 0x04) & 0xFFFF) | 0x06); /* memory + bus master */

    volatile uint32_t *hba = (volatile uint32_t *)(uint64_t)bar;
    hba[HBA_GHC] |= 0x80000000u;  /* AHCI enable */
    if (hba[HBA_CAP2] & 1) {      /* take ownership from the firmware */
        hba[HBA_BOHC] |= 2;
        wait_clear(&hba[HBA_BOHC], 1, 2);
    }
    uint32_t implemented = hba[HBA_PI];
    for (int i = 0; i < 32; i++)
        if (implemented & (1u << i))
            port_init(hba + (0x100 + i * 0x80) / 4, hba[HBA_CAP] >> 31);
}

void ahci_init(void)
{
    pci_find(0x010601, controller_init);
}
