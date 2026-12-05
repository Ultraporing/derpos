/* NVMe driver: polled (no interrupts), one command at a time, via a contiguous
   64 KiB bounce buffer per controller.

   Per controller: one admin queue pair and one I/O queue pair (QID 1), both
   with phase-bit polling. Every usable namespace becomes one struct disk.

   Sector translation: the disk layer always uses 512-byte sectors. Namespaces
   with a logical block size of 512..4096 bytes (power of two, no metadata) are
   supported. For blocks larger than 512 bytes, a read fetches every block that
   covers the requested sectors and copies the wanted part; a write that starts
   or ends inside a block first reads that block (read-modify-write), then
   writes whole blocks. Every write call ends with a Flush command.

   Errors: a command that completes with an error status just fails. A command
   that never completes may still own the buffers, so the controller is marked
   dead and not used again (like ahci.c). */
#include "storage.h"

#define MAX_CTRLS 4
#define MAX_NS 16
#define QDEPTH 64                     /* entries per queue: 4 KiB SQ, 1 KiB CQ */
#define BOUNCE_PAGES 16               /* 64 KiB */
#define ADMIN_TIMEOUT_MS 5000
#define IO_TIMEOUT_MS 10000

/* Controller registers, as dword indices */
#define R_CAP_LO 0
#define R_CAP_HI 1
#define R_VS     2
#define R_INTMS  3
#define R_CC     5
#define R_CSTS   7
#define R_AQA    9
#define R_ASQ_LO 10
#define R_ASQ_HI 11
#define R_ACQ_LO 12
#define R_ACQ_HI 13

#define CSTS_RDY 1u
#define CSTS_CFS 2u

/* Opcodes */
#define ADM_CREATE_SQ 0x01
#define ADM_CREATE_CQ 0x05
#define ADM_IDENTIFY  0x06
#define IO_FLUSH      0x00
#define IO_WRITE      0x01
#define IO_READ       0x02

struct queue {
    volatile uint32_t *sq;           /* 16 dwords per entry */
    volatile uint32_t *cq;           /* 4 dwords per entry */
    volatile uint32_t *sq_doorbell, *cq_doorbell;
    uint16_t size, tail, head, phase;
};

struct ctrl {
    volatile uint32_t *regs;
    struct queue admin, io;
    uint8_t *mem;                    /* pages: admin SQ, admin CQ, I/O SQ, I/O CQ, PRP list */
    uint64_t *prp_list;
    uint8_t *bounce;
    uint32_t max_bytes;              /* per command: bounce size, limited by MDTS */
    uint16_t cid;
    int dead;
};

struct ns {
    struct disk disk;
    struct ctrl *c;
    uint32_t nsid;
    uint32_t block_size;             /* bytes per logical block */
    uint32_t spb;                    /* 512-byte sectors per block */
};

static struct ctrl ctrls[MAX_CTRLS];
static int ctrl_count;
static struct ns namespaces[MAX_NS];
static int ns_count;

/* Timeouts use the timer, but also the TSC (assuming at most 5 GHz) and a
   spin count (at least 1 ns per iteration), so a stalled timer cannot hang us. */
struct deadline {
    uint64_t tick, tsc, spins;
};

static void deadline_set(struct deadline *d, uint32_t ms)
{
    d->tick = timer_ticks() + (uint64_t)ms * TIMER_HZ / 1000 + 1;
    d->tsc = __rdtsc() + (uint64_t)ms * 5000000;
    d->spins = (uint64_t)ms * 1000000;
}

static int deadline_passed(struct deadline *d)
{
    _mm_pause();
    return timer_ticks() > d->tick || __rdtsc() > d->tsc || --d->spins == 0;
}

/* Waits for CSTS.RDY == ready. Fails on timeout, fatal status or a vanished device. */
static int wait_ready(volatile uint32_t *regs, uint32_t ready, uint32_t ms)
{
    struct deadline dl;
    deadline_set(&dl, ms);
    for (;;) {
        uint32_t csts = regs[R_CSTS];
        if (csts == 0xFFFFFFFF)
            return -1;
        if ((csts & CSTS_RDY) == ready)
            return 0;
        if (ready && (csts & CSTS_CFS))
            return -1;
        if (deadline_passed(&dl))
            return -1;
    }
}

/* Fills PRP1/PRP2 for a physically contiguous buffer (identity mapped). */
static void set_prps(struct ctrl *c, uint32_t *cmd, uint64_t addr, uint32_t bytes)
{
    uint64_t first = PAGE_SIZE - (addr & (PAGE_SIZE - 1)); /* bytes in the first page */
    uint64_t prp2 = 0;
    if (bytes > first) {
        uint64_t next = addr + first;
        if (bytes - first <= PAGE_SIZE) {
            prp2 = next;
        } else {
            uint32_t n = 0;
            for (uint64_t p = next; p < addr + bytes; p += PAGE_SIZE)
                c->prp_list[n++] = p;
            prp2 = (uint64_t)c->prp_list;
        }
    }
    cmd[6] = (uint32_t)addr;
    cmd[7] = (uint32_t)(addr >> 32);
    cmd[8] = (uint32_t)prp2;
    cmd[9] = (uint32_t)(prp2 >> 32);
}

/* Submits one command and polls for its completion. cmd[0] holds the opcode. */
static int submit(struct ctrl *c, struct queue *q, uint32_t *cmd, uint32_t ms, uint32_t *result)
{
    if (c->dead)
        return -1;
    uint16_t cid = c->cid++;
    cmd[0] = (cmd[0] & 0xFF) | ((uint32_t)cid << 16);
    volatile uint32_t *e = q->sq + (uint32_t)q->tail * 16;
    for (int i = 0; i < 16; i++)
        e[i] = cmd[i];
    q->tail = (uint16_t)((q->tail + 1) % q->size);
    _mm_sfence();
    *q->sq_doorbell = q->tail;

    volatile uint32_t *ce = q->cq + (uint32_t)q->head * 4;
    struct deadline dl;
    deadline_set(&dl, ms);
    while (((ce[3] >> 16) & 1) != q->phase) {
        if (deadline_passed(&dl)) {
            c->dead = 1;
            kprintf("nvme: command %x timed out (CSTS %x), controller disabled\n",
                    (uint64_t)(cmd[0] & 0xFF), (uint64_t)c->regs[R_CSTS]);
            return -1;
        }
    }
    _ReadWriteBarrier();
    uint32_t dw0 = ce[0], dw3 = ce[3];
    q->head = (uint16_t)(q->head + 1);
    if (q->head == q->size) {
        q->head = 0;
        q->phase ^= 1;
    }
    *q->cq_doorbell = q->head;

    if ((dw3 & 0xFFFF) != cid) {
        c->dead = 1;
        kprintf("nvme: unexpected completion, controller disabled\n");
        return -1;
    }
    uint32_t status = (dw3 >> 17) & 0x7FFF;
    if (status) {
        kprintf("nvme: command %x failed, status %x\n", (uint64_t)(cmd[0] & 0xFF), (uint64_t)status);
        return -1;
    }
    if (result)
        *result = dw0;
    return 0;
}

/* Admin command with an optional 4 KiB page-aligned data buffer. */
static int admin(struct ctrl *c, uint32_t opcode, uint32_t nsid, uint32_t cdw10,
                 uint32_t cdw11, void *buf)
{
    uint32_t cmd[16];
    memset(cmd, 0, sizeof cmd);
    cmd[0] = opcode;
    cmd[1] = nsid;
    if (buf)
        set_prps(c, cmd, (uint64_t)buf, PAGE_SIZE);
    cmd[10] = cdw10;
    cmd[11] = cdw11;
    return submit(c, &c->admin, cmd, ADMIN_TIMEOUT_MS, NULL);
}

static int io(struct ns *n, uint32_t opcode, uint64_t block, uint32_t blocks, uint8_t *buf)
{
    uint32_t cmd[16];
    memset(cmd, 0, sizeof cmd);
    cmd[0] = opcode;
    cmd[1] = n->nsid;
    if (blocks) {
        set_prps(n->c, cmd, (uint64_t)buf, blocks * n->block_size);
        cmd[10] = (uint32_t)block;
        cmd[11] = (uint32_t)(block >> 32);
        cmd[12] = blocks - 1;
    }
    return submit(n->c, &n->c->io, cmd, IO_TIMEOUT_MS, NULL);
}

/* Splits a 512-byte sector range into the next chunk of whole blocks.
   Returns the number of sectors of the request covered by this chunk. */
static uint32_t chunk(struct ns *n, uint64_t lba, uint32_t count,
                      uint64_t *block, uint32_t *off, uint32_t *blocks)
{
    uint32_t max_blocks = n->c->max_bytes / n->block_size;
    *block = lba / n->spb;
    *off = (uint32_t)(lba % n->spb);
    uint64_t need = ((uint64_t)*off + count + n->spb - 1) / n->spb;
    *blocks = need < max_blocks ? (uint32_t)need : max_blocks;
    uint32_t take = *blocks * n->spb - *off;
    return take < count ? take : count;
}

static int nvme_read(struct disk *disk, uint64_t lba, uint32_t count, void *buf)
{
    struct ns *n = disk->ctx;
    uint8_t *out = buf;
    if (lba >= disk->sectors || count > disk->sectors - lba)
        return -1;
    while (count) {
        uint64_t block;
        uint32_t off, blocks;
        uint32_t take = chunk(n, lba, count, &block, &off, &blocks);
        if (io(n, IO_READ, block, blocks, n->c->bounce))
            return -1;
        memcpy(out, n->c->bounce + (size_t)off * SECTOR_SIZE, (size_t)take * SECTOR_SIZE);
        out += (size_t)take * SECTOR_SIZE;
        lba += take;
        count -= take;
    }
    return 0;
}

static int nvme_write(struct disk *disk, uint64_t lba, uint32_t count, const void *buf)
{
    struct ns *n = disk->ctx;
    uint8_t *bounce = n->c->bounce;
    const uint8_t *in = buf;
    if (lba >= disk->sectors || count > disk->sectors - lba)
        return -1;
    while (count) {
        uint64_t block;
        uint32_t off, blocks;
        uint32_t take = chunk(n, lba, count, &block, &off, &blocks);
        /* Partial first or last block: read it first (read-modify-write). */
        if (off && io(n, IO_READ, block, 1, bounce))
            return -1;
        if ((off + take) % n->spb && (blocks > 1 || !off) &&
            io(n, IO_READ, block + blocks - 1, 1, bounce + (size_t)(blocks - 1) * n->block_size))
            return -1;
        memcpy(bounce + (size_t)off * SECTOR_SIZE, in, (size_t)take * SECTOR_SIZE);
        if (io(n, IO_WRITE, block, blocks, bounce))
            return -1;
        in += (size_t)take * SECTOR_SIZE;
        lba += take;
        count -= take;
    }
    return io(n, IO_FLUSH, 0, 0, NULL);
}

static void queue_init(struct queue *q, volatile uint32_t *regs, uint32_t stride,
                       uint32_t qid, uint8_t *sq, uint8_t *cq, uint16_t size)
{
    volatile uint8_t *db = (volatile uint8_t *)regs + 0x1000;
    q->sq = (volatile uint32_t *)sq;
    q->cq = (volatile uint32_t *)cq;
    q->sq_doorbell = (volatile uint32_t *)(db + (2 * qid) * stride);
    q->cq_doorbell = (volatile uint32_t *)(db + (2 * qid + 1) * stride);
    q->size = size;
    q->tail = 0;
    q->head = 0;
    q->phase = 1;
}

static void copy_string(char *dst, const uint8_t *src, int len)
{
    int i;
    for (i = 0; i < len && src[i]; i++)
        dst[i] = (char)src[i];
    while (i > 0 && dst[i - 1] == ' ')
        i--;
    dst[i] = 0;
}

/* Identifies a namespace and registers it as a disk. Returns 1 if registered. */
static int namespace_init(struct ctrl *c, uint32_t nsid)
{
    if (ns_count >= MAX_NS || admin(c, ADM_IDENTIFY, nsid, 0, 0, c->bounce))
        return 0;
    const uint8_t *id = c->bounce;
    uint64_t nsze = *(const uint64_t *)id;
    uint32_t format = (id[26] & 0x0F) | ((uint32_t)(id[26] >> 5 & 3) << 4);
    uint32_t lbaf = *(const uint32_t *)(id + 128 + 4 * format);
    uint32_t lbads = (lbaf >> 16) & 0xFF;
    if (!nsze)
        return 0;
    if (format > id[25] || (lbaf & 0xFFFF) || lbads < 9 || lbads > 12) {
        kprintf("nvme: namespace %u ignored (block size 2^%u, metadata %u bytes)\n",
                (uint64_t)nsid, (uint64_t)lbads, (uint64_t)(lbaf & 0xFFFF));
        return 0;
    }
    struct ns *n = &namespaces[ns_count++];
    n->c = c;
    n->nsid = nsid;
    n->block_size = 1u << lbads;
    n->spb = n->block_size / SECTOR_SIZE;
    n->disk.sectors = nsze << (lbads - 9);
    n->disk.read = nvme_read;
    n->disk.write = nvme_write;
    n->disk.ctx = n;
    kprintf("nvme: namespace %u, %u blocks of %u bytes (%u MiB)\n", (uint64_t)nsid, nsze,
            (uint64_t)n->block_size, n->disk.sectors >> 11);
    disk_register(&n->disk);
    return 1;
}

static void controller_init(uint32_t pci)
{
    if (ctrl_count >= MAX_CTRLS)
        return;
    uint32_t bar = pci_read(pci, 0x10);
    if (bar & 1) /* I/O space BAR */
        return;
    uint64_t base = bar & ~0xFu;
    if ((bar & 6) == 4) /* 64-bit BAR */
        base |= (uint64_t)pci_read(pci, 0x14) << 32;
    if (!base)
        return;
    /* memory space + bus master, legacy interrupts off */
    pci_write(pci, 0x04, (pci_read(pci, 0x04) & 0xFFFF) | 0x0406);

    volatile uint32_t *r = (volatile uint32_t *)base;
    uint32_t cap_lo = r[R_CAP_LO], cap_hi = r[R_CAP_HI];
    if (cap_lo == 0xFFFFFFFF)
        return;
    uint32_t mqes = (cap_lo & 0xFFFF) + 1;
    uint32_t timeout_ms = ((cap_lo >> 24) & 0xFF) * 500;
    uint32_t stride = 4u << (cap_hi & 0xF);
    if (timeout_ms < 1000)
        timeout_ms = 1000;
    if (!(cap_hi & (1u << 5)) || ((cap_hi >> 16) & 0xF)) {
        kprintf("nvme: controller without NVM command set or 4 KiB pages ignored\n");
        return;
    }

    /* Reset. Clearing EN while a previous enable is still in progress is undefined. */
    if (r[R_CC] & 1) {
        wait_ready(r, CSTS_RDY, timeout_ms);
        r[R_CC] &= ~1u;
    }
    if (wait_ready(r, 0, timeout_ms)) {
        kprintf("nvme: controller reset timed out\n");
        return;
    }

    struct ctrl *c = &ctrls[ctrl_count];
    memset(c, 0, sizeof *c);
    c->regs = r;
    c->mem = page_alloc(5);
    c->bounce = page_alloc(BOUNCE_PAGES);
    if (!c->mem || !c->bounce) {
        if (c->mem)
            page_free(c->mem, 5);
        if (c->bounce)
            page_free(c->bounce, BOUNCE_PAGES);
        return;
    }
    memset(c->mem, 0, 5 * PAGE_SIZE);
    c->prp_list = (uint64_t *)(c->mem + 4 * PAGE_SIZE);
    c->max_bytes = BOUNCE_PAGES * PAGE_SIZE;
    uint16_t io_size = (uint16_t)(mqes < QDEPTH ? mqes : QDEPTH);
    queue_init(&c->admin, r, stride, 0, c->mem, c->mem + PAGE_SIZE, QDEPTH);
    queue_init(&c->io, r, stride, 1, c->mem + 2 * PAGE_SIZE, c->mem + 3 * PAGE_SIZE, io_size);

    uint64_t asq = (uint64_t)c->mem, acq = asq + PAGE_SIZE;
    r[R_INTMS] = 0xFFFFFFFF;
    r[R_AQA] = ((uint32_t)(QDEPTH - 1) << 16) | (QDEPTH - 1);
    r[R_ASQ_LO] = (uint32_t)asq;
    r[R_ASQ_HI] = (uint32_t)(asq >> 32);
    r[R_ACQ_LO] = (uint32_t)acq;
    r[R_ACQ_HI] = (uint32_t)(acq >> 32);
    /* IOCQES = 16 bytes, IOSQES = 64 bytes, MPS = 4 KiB, round robin, NVM command set */
    r[R_CC] = (4u << 20) | (6u << 16) | 1;
    if (wait_ready(r, CSTS_RDY, timeout_ms)) {
        kprintf("nvme: controller enable failed (CSTS %x)\n", (uint64_t)r[R_CSTS]);
        goto fail;
    }

    /* Identify controller */
    if (admin(c, ADM_IDENTIFY, 0, 1, 0, c->bounce))
        goto fail;
    char model[41], serial[21];
    copy_string(model, c->bounce + 24, 40);
    copy_string(serial, c->bounce + 4, 20);
    uint32_t mdts = c->bounce[77];
    uint32_t nn = *(const uint32_t *)(c->bounce + 516);
    if (mdts && mdts < 20 && ((uint32_t)PAGE_SIZE << mdts) < c->max_bytes)
        c->max_bytes = (uint32_t)PAGE_SIZE << mdts;
    uint32_t vs = r[R_VS];
    kprintf("nvme: %s (serial %s), NVMe %u.%u, %u namespaces, %u KiB per command\n",
            model, serial, (uint64_t)(vs >> 16), (uint64_t)((vs >> 8) & 0xFF), (uint64_t)nn,
            (uint64_t)(c->max_bytes / 1024));

    /* I/O completion queue 1 (physically contiguous, polled), then submission queue 1 */
    uint32_t qsize = (uint32_t)(io_size - 1) << 16;
    if (admin(c, ADM_CREATE_CQ, 0, qsize | 1, 1, c->mem + 3 * PAGE_SIZE) ||
        admin(c, ADM_CREATE_SQ, 0, qsize | 1, (1u << 16) | 1, c->mem + 2 * PAGE_SIZE))
        goto fail;

    /* Active namespace list (NVMe 1.1+); older controllers: try 1..NN. */
    uint32_t list[MAX_NS], count = 0;
    if (vs >= 0x10100 && !admin(c, ADM_IDENTIFY, 0, 2, 0, c->bounce)) {
        const uint32_t *ids = (const uint32_t *)c->bounce;
        while (count < MAX_NS && ids[count]) {
            list[count] = ids[count];
            count++;
        }
    } else {
        if (c->dead)
            goto fail;
        for (count = 0; count < MAX_NS && count < nn; count++)
            list[count] = count + 1;
    }

    ctrl_count++;
    int registered = 0;
    for (uint32_t i = 0; i < count; i++)
        registered += namespace_init(c, list[i]);
    if (registered || c->dead) /* a dead controller may still own the buffers */
        return;
    ctrl_count--;

fail:
    if (c->dead)
        return;
    r[R_CC] &= ~1u;
    if (!wait_ready(r, 0, timeout_ms)) {
        page_free(c->mem, 5);
        page_free(c->bounce, BOUNCE_PAGES);
    }
}

void nvme_init(void)
{
    pci_find(0x010802, controller_init);
}
