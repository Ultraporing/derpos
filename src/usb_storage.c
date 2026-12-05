/* USB mass storage: Bulk-Only Transport with SCSI commands, LUN 0 only,
   512-byte blocks only. One command at a time through a 64 KiB bounce buffer. */
#include "usb.h"
#include "storage.h"

#define MAX_STICKS 4
#define BOUNCE_SIZE 65536
#define BOUNCE_SECTORS (BOUNCE_SIZE / SECTOR_SIZE)

struct stick {
    struct disk disk;
    struct usb_device *dev;
    uint8_t in, out, iface;
    uint32_t tag;
    uint8_t *io;     /* page: CBW at 0, CSW at 512, small data at 1024, sense at 2048 */
    uint8_t *bounce; /* 64 KiB, 64 KiB aligned (a TRB must not cross 64 KiB) */
};
static struct stick sticks[MAX_STICKS];
static int stick_count;

static void put32(uint8_t *p, uint32_t v) { memcpy(p, &v, 4); }
static uint32_t get32(const uint8_t *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static uint32_t be32(const uint8_t *p)
{
    return (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 | (uint32_t)p[2] << 8 | p[3];
}
static void put_be32(uint8_t *p, uint32_t v)
{
    p[0] = (uint8_t)(v >> 24);
    p[1] = (uint8_t)(v >> 16);
    p[2] = (uint8_t)(v >> 8);
    p[3] = (uint8_t)v;
}

static void reset_recovery(struct stick *s)
{
    usb_control(s->dev, 0x21, 0xFF /* Bulk-Only Mass Storage Reset */, 0, s->iface, NULL, 0);
    usb_control(s->dev, 0x02, 1 /* CLEAR_FEATURE(ENDPOINT_HALT) */, 0, s->in, NULL, 0);
    usb_control(s->dev, 0x02, 1, 0, s->out, NULL, 0);
}

/* One BOT command. data must be DMA-able. Returns the CSW status (0 passed,
   1 failed) or -1 on a transport error. */
static int bot(struct stick *s, const uint8_t *cb, uint8_t cb_len, void *data, uint32_t length, int in)
{
    struct usb_device *d = s->dev;
    uint8_t *cbw = s->io, *csw = s->io + 512;
    if (d->dead)
        return -1;
    memset(cbw, 0, 31);
    put32(cbw, 0x43425355);
    put32(cbw + 4, ++s->tag);
    put32(cbw + 8, length);
    cbw[12] = in ? 0x80 : 0;
    cbw[14] = cb_len;
    memcpy(cbw + 15, cb, cb_len);
    if (usb_transfer(d, s->out, cbw, 31, 5000) != 31) {
        reset_recovery(s);
        return -1;
    }
    if (length) {
        int r = usb_transfer(d, in ? s->in : s->out, data, length, 20000);
        if (r < 0 && r != USB_STALLED) { /* a stall is answered by the CSW */
            reset_recovery(s);
            return -1;
        }
    }
    int r = usb_transfer(d, s->in, csw, 13, 5000);
    if (r == USB_STALLED)
        r = usb_transfer(d, s->in, csw, 13, 5000);
    if (r != 13 || get32(csw) != 0x53425355 || get32(csw + 4) != s->tag || csw[12] > 1) {
        reset_recovery(s);
        return -1;
    }
    return csw[12];
}

/* Runs a SCSI command; on CHECK CONDITION fetches the sense data. */
static int scsi(struct stick *s, const uint8_t *cb, uint8_t cb_len, void *data, uint32_t length, int in)
{
    int status = bot(s, cb, cb_len, data, length, in);
    if (status == 1) {
        static const uint8_t sense[6] = { 0x03, 0, 0, 0, 18, 0 }; /* REQUEST SENSE */
        bot(s, sense, 6, s->io + 2048, 18, 1);
    }
    return status;
}

static int transfer(struct stick *s, uint64_t lba, uint32_t count, int write)
{
    uint8_t cb[16];
    uint8_t len = 10;
    memset(cb, 0, sizeof(cb));
    if (lba + count > 0xFFFFFFFFull) {
        cb[0] = write ? 0x8A : 0x88; /* WRITE(16) / READ(16) */
        put_be32(cb + 2, (uint32_t)(lba >> 32));
        put_be32(cb + 6, (uint32_t)lba);
        put_be32(cb + 10, count);
        len = 16;
    } else {
        cb[0] = write ? 0x2A : 0x28; /* WRITE(10) / READ(10) */
        put_be32(cb + 2, (uint32_t)lba);
        cb[7] = (uint8_t)(count >> 8);
        cb[8] = (uint8_t)count;
    }
    for (int attempt = 0; attempt < 2; attempt++) /* retry once, e.g. after UNIT ATTENTION */
        if (scsi(s, cb, len, s->bounce, count * SECTOR_SIZE, !write) == 0)
            return 0;
    kprintf("usb-storage: %s failed at LBA %u\n", write ? "write" : "read", lba);
    return -1;
}

static int stick_read(struct disk *disk, uint64_t lba, uint32_t count, void *buf)
{
    struct stick *s = disk->ctx;
    uint8_t *out = buf;
    if (lba >= disk->sectors || count > disk->sectors - lba)
        return -1;
    while (count) {
        uint32_t n = count < BOUNCE_SECTORS ? count : BOUNCE_SECTORS;
        if (transfer(s, lba, n, 0))
            return -1;
        memcpy(out, s->bounce, (size_t)n * SECTOR_SIZE);
        out += (size_t)n * SECTOR_SIZE;
        lba += n;
        count -= n;
    }
    return 0;
}

static int stick_write(struct disk *disk, uint64_t lba, uint32_t count, const void *buf)
{
    struct stick *s = disk->ctx;
    const uint8_t *in = buf;
    if (lba >= disk->sectors || count > disk->sectors - lba)
        return -1;
    while (count) {
        uint32_t n = count < BOUNCE_SECTORS ? count : BOUNCE_SECTORS;
        memcpy(s->bounce, in, (size_t)n * SECTOR_SIZE);
        if (transfer(s, lba, n, 1))
            return -1;
        in += (size_t)n * SECTOR_SIZE;
        lba += n;
        count -= n;
    }
    static const uint8_t sync[10] = { 0x35 }; /* SYNCHRONIZE CACHE(10), whole medium */
    /* Sticks without a write cache may reject it; only transport errors count. */
    return scsi(s, sync, 10, NULL, 0, 0) < 0 ? -1 : 0;
}

/* 64 KiB aligned to 64 KiB: allocate 32 pages, keep the aligned middle. */
static uint8_t *alloc_bounce(void)
{
    uint8_t *p = page_alloc(2 * BOUNCE_SIZE / PAGE_SIZE);
    if (!p)
        return NULL;
    uint8_t *aligned = (uint8_t *)(((uint64_t)p + BOUNCE_SIZE - 1) & ~(uint64_t)(BOUNCE_SIZE - 1));
    if (aligned > p)
        page_free(p, (size_t)(aligned - p) / PAGE_SIZE);
    uint8_t *tail = aligned + BOUNCE_SIZE, *end = p + 2 * BOUNCE_SIZE;
    if (end > tail)
        page_free(tail, (size_t)(end - tail) / PAGE_SIZE);
    return aligned;
}

static int storage_match(const uint8_t *iface)
{
    return iface[5] == 8 && iface[6] == 6 && iface[7] == 0x50; /* SCSI, bulk-only */
}

static int storage_start(struct usb_device *d, const uint8_t *iface, const uint8_t *end)
{
    const uint8_t *ep_in = usb_find_endpoint(iface, end, 2, 1);
    const uint8_t *ep_out = usb_find_endpoint(iface, end, 2, 0);
    if (!ep_in || !ep_out || stick_count >= MAX_STICKS)
        return -1;
    struct stick *s = &sticks[stick_count];
    memset(s, 0, sizeof(*s));
    s->dev = d;
    s->in = ep_in[2];
    s->out = ep_out[2];
    s->iface = iface[2];
    if (!s->io && !(s->io = page_alloc(1)))
        return -1;
    if (!(s->bounce = alloc_bounce()))
        return -1;
    uint8_t *data = s->io + 1024;

    static const uint8_t inquiry[6] = { 0x12, 0, 0, 0, 36, 0 };
    if (scsi(s, inquiry, 6, data, 36, 1) != 0) {
        kprintf("usb-storage: INQUIRY failed\n");
        return -1;
    }
    if ((data[0] & 0x1F) != 0) {
        kprintf("usb-storage: not a direct-access device (type %u)\n", (uint64_t)(data[0] & 0x1F));
        return -1;
    }

    static const uint8_t test_ready[6] = { 0 };
    int ready = 0;
    for (int i = 0; i < 20 && !ready; i++) { /* first answers are often UNIT ATTENTION */
        int r = scsi(s, test_ready, 6, NULL, 0, 0);
        if (r < 0 && d->dead)
            return -1;
        ready = r == 0;
        if (!ready)
            usb_delay(100);
    }
    if (!ready) {
        kprintf("usb-storage: medium not ready\n");
        return -1;
    }

    static const uint8_t capacity10[10] = { 0x25 };
    uint64_t last = 0;
    uint32_t block = 0;
    int ok = 0;
    for (int i = 0; i < 3 && !ok; i++)
        ok = scsi(s, capacity10, 10, data, 8, 1) == 0;
    if (ok) {
        last = be32(data);
        block = be32(data + 4);
    }
    if (ok && last == 0xFFFFFFFF) { /* more than 2 TiB */
        static const uint8_t capacity16[16] = { 0x9E, 0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0 };
        ok = scsi(s, capacity16, 16, data, 32, 1) == 0;
        last = (uint64_t)be32(data) << 32 | be32(data + 4);
        block = be32(data + 8);
    }
    if (!ok) {
        kprintf("usb-storage: READ CAPACITY failed\n");
        return -1;
    }
    if (block != SECTOR_SIZE) {
        kprintf("usb-storage: %u byte blocks are not supported (512 only)\n", (uint64_t)block);
        return -1;
    }
    s->disk.sectors = last + 1;
    s->disk.read = stick_read;
    s->disk.write = stick_write;
    s->disk.ctx = s;
    stick_count++;
    disk_register(&s->disk);
    kprintf("usb-storage: %u MiB\n", s->disk.sectors / 2048);
    return 0;
}

const struct usb_driver usb_storage_driver = { "usb-storage", storage_match, storage_start };
