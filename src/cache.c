/* Block cache: an LRU cache of 4 KiB blocks in front of every driver disk.

   cache_wrap() turns a raw driver disk into a cached one with the same
   interface. Policy:
   - read: small reads are served from the cache; misses are filled in one
     device read, extended by a readahead window that doubles (up to 1 MiB)
     while the reader stays sequential. Reads of 64 KiB or more go straight
     into the caller's buffer (zero-copy in the drivers) and only get dirty
     cached blocks copied over them.
   - write: goes straight to the device (write-through) and updates cached
     copies. The device's own write cache is only flushed by a barrier.
   - cache_write_deferred: write-back. Only dirties cached blocks; they reach
     the device at the next barrier (sorted, merged into large requests and
     issued in parallel through the driver's batch op), or when evicted.
   Filesystems that order their metadata writes put a cache_barrier between
   the steps (see fat32.c). Nothing is written behind the caller's back except
   evictions, which belong to the current (unordered) step anyway.

   Also here: TSC timing, 512-byte sector translation for 4 KiB-block
   devices and the storage benchmark. */
#include "blk.h"

#define CBLOCK 4096u
#define CSPB 8u                         /* sectors per cache block */
#define CACHE_BYTES (16u << 20)         /* cache size: 16 MiB */
#define NBLOCKS (CACHE_BYTES / CBLOCK)
#define HASH_SIZE 8192u
#define BYPASS_SECTORS 128u             /* requests of >= 64 KiB bypass the cache */
#define RA_MIN 8u                       /* readahead window in blocks: 32 KiB .. */
#define RA_MAX 256u                     /* .. 1 MiB */
#define STAGE_BYTES (1u << 20)
#define MAX_CDISKS 16
#define MAX_BATCH 64

struct cdisk;

struct cblock {
    struct cdisk *cd;                   /* NULL: free */
    uint64_t blk;                       /* block number on the raw disk */
    uint8_t *data;
    struct cblock *hnext;
    struct cblock *prev, *next;         /* LRU list, most recently used first */
    uint32_t nsect;                     /* 8, less for a partial last block */
    int dirty;
};

struct cdisk {
    struct disk disk;
    struct disk *raw;
    const struct blk_ops *ops;
    uint64_t seq_next;                  /* where a sequential reader continues */
    uint32_t ra;                        /* current readahead window */
    uint32_t dirty;                     /* dirty blocks */
    uint32_t id;
};

static struct cdisk cdisks[MAX_CDISKS];
static int cdisk_count;
static struct cblock *blocks;           /* NBLOCKS entries */
static struct cblock *hash[HASH_SIZE];
static struct cblock lru;               /* sentinel */
static uint8_t *stage;                  /* STAGE_BYTES for merging blocks */
static struct cblock **sorted;          /* NBLOCKS entries, for write-back */
static int cache_state;                 /* 0 not set up, 1 ready, -1 no memory */

/* ---- time ---- */

uint64_t blk_tsc_per_ms;

void blk_time_init(void)
{
    if (blk_tsc_per_ms)
        return;
    int bits = acpi_pm_timer_bits();
    if (!bits) {
        blk_tsc_per_ms = 5000000; /* assume at most 5 GHz: timeouts only get longer */
        return;
    }
    uint32_t mask = bits == 32 ? 0xFFFFFFFFu : 0xFFFFFFu, ticks;
    uint32_t start = acpi_pm_timer_read();
    uint64_t t0 = __rdtsc(), spins = 200000000;
    do
        ticks = (acpi_pm_timer_read() - start) & mask;
    while (ticks < 35795 && --spins); /* 10 ms */
    uint64_t t1 = __rdtsc();
    if (!spins || t1 <= t0 || !ticks) {
        blk_tsc_per_ms = 5000000;
        return;
    }
    blk_tsc_per_ms = (t1 - t0) * 3579545 / ((uint64_t)ticks * 1000);
    if (!blk_tsc_per_ms)
        blk_tsc_per_ms = 1;
}

uint64_t blk_time_us(void)
{
    blk_time_init();
    uint64_t t = __rdtsc();
    return t / blk_tsc_per_ms * 1000 + t % blk_tsc_per_ms * 1000 / blk_tsc_per_ms;
}

/* ---- 512-byte translation ---- */

int blk_rw512(struct disk *raw, uint32_t spb, uint8_t *bounce, blk_xfer_fn xfer,
              uint64_t lba, uint32_t count, void *buf, int write)
{
    uint8_t *p = buf;
    while (count) {
        uint64_t block = lba / spb;
        uint32_t off = (uint32_t)(lba % spb), take;
        if (off || count < spb) { /* partial block: read it (and write it back) */
            take = spb - off < count ? spb - off : count;
            if (xfer(raw, block, 1, bounce, 0))
                return -1;
            if (write) {
                memcpy(bounce + (size_t)off * SECTOR_SIZE, p, (size_t)take * SECTOR_SIZE);
                if (xfer(raw, block, 1, bounce, 1))
                    return -1;
            } else {
                memcpy(p, bounce + (size_t)off * SECTOR_SIZE, (size_t)take * SECTOR_SIZE);
            }
        } else {
            uint32_t nblk = count / spb;
            take = nblk * spb;
            if (xfer(raw, block, nblk, p, write))
                return -1;
        }
        p += (size_t)take * SECTOR_SIZE;
        lba += take;
        count -= take;
    }
    return 0;
}

/* ---- cache internals ---- */

static int cache_setup(void)
{
    if (cache_state)
        return cache_state > 0;
    cache_state = -1;
    size_t meta = (NBLOCKS * (sizeof(struct cblock) + sizeof(struct cblock *)) + PAGE_SIZE - 1) / PAGE_SIZE;
    uint8_t *pool = page_alloc(NBLOCKS);
    uint8_t *m = page_alloc(meta);
    uint8_t *st = page_alloc(STAGE_BYTES / PAGE_SIZE);
    if (!pool || !m || !st) {
        if (pool)
            page_free(pool, NBLOCKS);
        if (m)
            page_free(m, meta);
        if (st)
            page_free(st, STAGE_BYTES / PAGE_SIZE);
        kprintf("cache: not enough memory, disks run uncached\n");
        return 0;
    }
    memset(m, 0, meta * PAGE_SIZE);
    blocks = (struct cblock *)m;
    sorted = (struct cblock **)(m + NBLOCKS * sizeof(struct cblock));
    stage = st;
    lru.next = lru.prev = &lru;
    for (uint32_t i = 0; i < NBLOCKS; i++) {
        struct cblock *b = &blocks[i];
        b->data = pool + (size_t)i * CBLOCK;
        b->prev = lru.prev;
        b->next = &lru;
        lru.prev->next = b;
        lru.prev = b;
    }
    cache_state = 1;
    return 1;
}

static uint32_t hash_of(struct cdisk *cd, uint64_t blk)
{
    return (uint32_t)((blk * 0x9E3779B97F4A7C15ull + cd->id * 0x632BE5ABull) >> 40) % HASH_SIZE;
}

static struct cblock *lookup(struct cdisk *cd, uint64_t blk)
{
    for (struct cblock *b = hash[hash_of(cd, blk)]; b; b = b->hnext)
        if (b->blk == blk && b->cd == cd)
            return b;
    return NULL;
}

static void touch(struct cblock *b)
{
    b->prev->next = b->next;
    b->next->prev = b->prev;
    b->next = lru.next;
    b->prev = &lru;
    lru.next->prev = b;
    lru.next = b;
}

static void unhash(struct cblock *b)
{
    struct cblock **pp = &hash[hash_of(b->cd, b->blk)];
    while (*pp && *pp != b)
        pp = &(*pp)->hnext;
    if (*pp)
        *pp = b->hnext;
    b->cd = NULL;
}

/* Takes the least recently used block, writing it back if dirty. */
static struct cblock *get_free(void)
{
    struct cblock *b = lru.prev;
    if (b == &lru)
        return NULL;
    if (b->cd) {
        if (b->dirty) {
            struct cdisk *cd = b->cd;
            if (cd->raw->write(cd->raw, b->blk * CSPB, b->nsect, b->data))
                return NULL;
            b->dirty = 0;
            cd->dirty--;
        }
        unhash(b);
    }
    return b;
}

static void insert(struct cblock *b, struct cdisk *cd, uint64_t blk)
{
    uint64_t first = blk * CSPB, left = cd->raw->sectors - first;
    b->cd = cd;
    b->blk = blk;
    b->nsect = left < CSPB ? (uint32_t)left : CSPB;
    b->dirty = 0;
    uint32_t h = hash_of(cd, blk);
    b->hnext = hash[h];
    hash[h] = b;
    touch(b);
}

/* Copies between a cached block and a request buffer where they overlap. */
static void copy_overlap(struct cblock *b, uint64_t lba, uint32_t count, uint8_t *buf, int to_block)
{
    uint64_t bs = b->blk * CSPB, be = bs + b->nsect, rs = lba, re = lba + count;
    uint64_t s = bs > rs ? bs : rs, e = be < re ? be : re;
    if (s >= e)
        return;
    uint8_t *cached = b->data + (s - bs) * SECTOR_SIZE, *req = buf + (s - rs) * SECTOR_SIZE;
    size_t n = (size_t)(e - s) * SECTOR_SIZE;
    if (to_block)
        memcpy(cached, req, n);
    else
        memcpy(req, cached, n);
}

/* Calls fn for every cached block of cd overlapping the sector range. */
static void for_range(struct cdisk *cd, uint64_t lba, uint32_t count, int dirty_only,
                      void (*fn)(struct cblock *, uint64_t, uint32_t, uint8_t *), uint8_t *buf)
{
    uint64_t first = lba / CSPB, last = (lba + count - 1) / CSPB;
    if (last - first + 1 > NBLOCKS) {
        for (uint32_t i = 0; i < NBLOCKS; i++) {
            struct cblock *b = &blocks[i];
            if (b->cd == cd && b->blk >= first && b->blk <= last && (b->dirty || !dirty_only))
                fn(b, lba, count, buf);
        }
        return;
    }
    for (uint64_t blk = first; blk <= last; blk++) {
        struct cblock *b = lookup(cd, blk);
        if (b && (b->dirty || !dirty_only))
            fn(b, lba, count, buf);
    }
}

static void overlay_fn(struct cblock *b, uint64_t lba, uint32_t count, uint8_t *buf)
{
    copy_overlap(b, lba, count, buf, 0);
}

static void update_fn(struct cblock *b, uint64_t lba, uint32_t count, uint8_t *buf)
{
    copy_overlap(b, lba, count, buf, 1);
}

/* Reads n missing blocks starting at blk with one device read. */
static int fill(struct cdisk *cd, uint64_t blk, uint32_t n)
{
    uint64_t first = blk * CSPB, left = cd->raw->sectors - first;
    uint64_t sect = (uint64_t)n * CSPB;
    if (sect > left)
        sect = left;
    if (cd->raw->read(cd->raw, first, (uint32_t)sect, stage))
        return -1;
    for (uint32_t i = 0; i < n; i++) {
        struct cblock *b = get_free();
        if (!b)
            return -1;
        insert(b, cd, blk + i);
        memcpy(b->data, stage + (size_t)i * CBLOCK, (size_t)b->nsect * SECTOR_SIZE);
    }
    return 0;
}

static int cache_read(struct disk *d, uint64_t lba, uint32_t count, void *buf)
{
    struct cdisk *cd = d->ctx;
    struct disk *raw = cd->raw;
    uint8_t *out = buf;
    if (lba >= d->sectors || count > d->sectors - lba)
        return -1;
    if (!count)
        return 0;
    if (cache_state <= 0)
        return raw->read(raw, lba, count, buf);
    int sequential = lba == cd->seq_next;
    cd->seq_next = lba + count;
    if (count >= BYPASS_SECTORS) {
        if (raw->read(raw, lba, count, buf))
            return -1;
        if (cd->dirty)
            for_range(cd, lba, count, 1, overlay_fn, out);
        return 0;
    }
    if (sequential)
        cd->ra = cd->ra ? (cd->ra * 2 < RA_MAX ? cd->ra * 2 : RA_MAX) : RA_MIN;
    else
        cd->ra = 0;

    uint64_t last = (lba + count - 1) / CSPB, end_blk = (raw->sectors - 1) / CSPB;
    for (uint64_t blk = lba / CSPB; blk <= last; blk++) {
        struct cblock *b = lookup(cd, blk);
        if (!b) {
            /* The missing run: the rest of the request plus readahead,
               up to the next cached block. */
            uint64_t limit = last - blk + 1 + cd->ra;
            if (limit > STAGE_BYTES / CBLOCK)
                limit = STAGE_BYTES / CBLOCK;
            if (limit > end_blk - blk + 1)
                limit = end_blk - blk + 1;
            uint32_t n = 1;
            while (n < limit && !lookup(cd, blk + n))
                n++;
            if (fill(cd, blk, n) || !(b = lookup(cd, blk))) {
                /* No cache block: read the rest directly. */
                uint64_t s = blk * CSPB > lba ? blk * CSPB : lba;
                return raw->read(raw, s, (uint32_t)(lba + count - s), out + (s - lba) * SECTOR_SIZE);
            }
        }
        copy_overlap(b, lba, count, out, 0);
        touch(b);
    }
    return 0;
}

static int cache_write(struct disk *d, uint64_t lba, uint32_t count, const void *buf)
{
    struct cdisk *cd = d->ctx;
    if (lba >= d->sectors || count > d->sectors - lba)
        return -1;
    if (!count)
        return 0;
    if (cd->raw->write(cd->raw, lba, count, buf))
        return -1;
    if (cache_state > 0)
        for_range(cd, lba, count, 0, update_fn, (uint8_t *)buf);
    return 0;
}

static int is_cached(struct disk *d)
{
    return d && d->read == cache_read;
}

struct disk *cache_wrap(struct disk *raw, const struct blk_ops *ops)
{
    if (cdisk_count >= MAX_CDISKS)
        return raw;
    cache_setup();
    struct cdisk *cd = &cdisks[cdisk_count];
    cd->id = (uint32_t)cdisk_count++;
    cd->raw = raw;
    cd->ops = ops;
    cd->seq_next = ~0ull;
    cd->disk.sectors = raw->sectors;
    cd->disk.read = cache_read;
    cd->disk.write = cache_write;
    cd->disk.ctx = cd;
    return &cd->disk;
}

struct disk *cache_raw(struct disk *d, const struct blk_ops **ops)
{
    if (!is_cached(d)) {
        if (ops)
            *ops = NULL;
        return d;
    }
    struct cdisk *cd = d->ctx;
    if (ops)
        *ops = cd->ops;
    return cd->raw;
}

int cache_write_deferred(struct disk *d, uint64_t lba, uint32_t count, const void *buf)
{
    if (!is_cached(d))
        return d->write(d, lba, count, buf);
    struct cdisk *cd = d->ctx;
    const uint8_t *in = buf;
    if (lba >= d->sectors || count > d->sectors - lba)
        return -1;
    if (!count)
        return 0;
    if (cache_state <= 0 || count > NBLOCKS / 4 * CSPB)
        return cache_write(d, lba, count, buf);
    uint64_t last = (lba + count - 1) / CSPB;
    for (uint64_t blk = lba / CSPB; blk <= last; blk++) {
        struct cblock *b = lookup(cd, blk);
        if (!b) {
            uint64_t bs = blk * CSPB, left = cd->raw->sectors - bs;
            uint32_t nsect = left < CSPB ? (uint32_t)left : CSPB;
            int covered = lba <= bs && lba + count >= bs + nsect;
            if (!(b = get_free()))
                return -1;
            if (!covered && cd->raw->read(cd->raw, bs, nsect, b->data))
                return -1; /* b stays free */
            insert(b, cd, blk);
        }
        copy_overlap(b, lba, count, (uint8_t *)in, 1);
        if (!b->dirty) {
            b->dirty = 1;
            cd->dirty++;
        }
        touch(b);
    }
    return 0;
}

static void sort_blocks(struct cblock **a, uint32_t n)
{
    /* Shell sort by block number: n <= 4096, cheap next to the I/O. */
    static const uint32_t gaps[] = { 1750, 701, 301, 132, 57, 23, 10, 4, 1 };
    for (int g = 0; g < 9; g++) {
        uint32_t gap = gaps[g];
        for (uint32_t i = gap; i < n; i++) {
            struct cblock *t = a[i];
            uint32_t j = i;
            for (; j >= gap && a[j - gap]->blk > t->blk; j -= gap)
                a[j] = a[j - gap];
            a[j] = t;
        }
    }
}

/* Writes all dirty blocks of cd: sorted, adjacent blocks merged into one
   request (through the staging buffer), up to MAX_BATCH requests at once. */
static int write_back(struct cdisk *cd)
{
    struct blk_req reqs[MAX_BATCH];
    uint32_t first[MAX_BATCH], len[MAX_BATCH];
    uint32_t n = 0, nreq = 0, staged = 0;
    int err = 0;

    if (!cd->dirty || cache_state <= 0)
        return 0;
    for (uint32_t i = 0; i < NBLOCKS; i++)
        if (blocks[i].cd == cd && blocks[i].dirty)
            sorted[n++] = &blocks[i];
    sort_blocks(sorted, n);

    for (uint32_t i = 0; i <= n; i++) {
        uint32_t run = 0;
        if (i < n) {
            while (i + run < n && run < STAGE_BYTES / CBLOCK &&
                   (run == 0 || (sorted[i + run]->blk == sorted[i + run - 1]->blk + 1 &&
                                 sorted[i + run - 1]->nsect == CSPB)))
                run++;
        }
        /* Submit what we have if this run does not fit any more. */
        if (nreq && (i == n || nreq == MAX_BATCH || (run > 1 && staged + run > STAGE_BYTES / CBLOCK))) {
            if (cd->ops && cd->ops->batch) {
                cd->ops->batch(cd->raw, reqs, nreq);
            } else {
                for (uint32_t r = 0; r < nreq; r++)
                    reqs[r].status = cd->raw->write(cd->raw, reqs[r].lba, reqs[r].count, reqs[r].buf);
            }
            for (uint32_t r = 0; r < nreq; r++) {
                if (reqs[r].status) {
                    err = -1;
                    continue;
                }
                for (uint32_t k = 0; k < len[r]; k++) {
                    struct cblock *b = sorted[first[r] + k];
                    if (b->dirty) {
                        b->dirty = 0;
                        cd->dirty--;
                    }
                }
            }
            nreq = 0;
            staged = 0;
        }
        if (i == n)
            break;
        struct blk_req *r = &reqs[nreq];
        r->lba = sorted[i]->blk * CSPB;
        r->count = (run - 1) * CSPB + sorted[i + run - 1]->nsect;
        r->write = 1;
        r->status = 0;
        if (run == 1) {
            r->buf = sorted[i]->data; /* zero-copy */
        } else {
            r->buf = stage + (size_t)staged * CBLOCK;
            for (uint32_t k = 0; k < run; k++)
                memcpy(stage + (size_t)(staged + k) * CBLOCK, sorted[i + k]->data, CBLOCK);
            staged += run;
        }
        first[nreq] = i;
        len[nreq] = run;
        nreq++;
        i += run - 1;
    }
    return err;
}

int cache_barrier(struct disk *d)
{
    if (!is_cached(d))
        return 0;
    struct cdisk *cd = d->ctx;
    int err = write_back(cd);
    if (cd->ops && cd->ops->flush && cd->ops->flush(cd->raw))
        err = -1;
    return err;
}

int cache_sync(void)
{
    int err = 0;
    for (int i = 0; i < cdisk_count; i++)
        if (cache_barrier(&cdisks[i].disk))
            err = -1;
    return err;
}

int disk_flush_all(void)
{
    return cache_sync();
}

void cache_drop(struct disk *d)
{
    if (!is_cached(d) || cache_state <= 0)
        return;
    struct cdisk *cd = d->ctx;
    for (uint32_t i = 0; i < NBLOCKS; i++)
        if (blocks[i].cd == cd && !blocks[i].dirty)
            unhash(&blocks[i]);
    cd->seq_next = ~0ull;
    cd->ra = 0;
}

/* ---- benchmark ---- */

static void print_rate(const char *what, uint64_t bytes, uint64_t us)
{
    if (!us)
        us = 1;
    uint64_t r10 = bytes * 10000000 / (us * 1048576);
    kprintf("  %s: %u MiB in %u ms = %u.%u MiB/s\n", what, bytes >> 20, us / 1000,
            r10 / 10, r10 % 10);
}

static uint64_t rng_state = 0x2545F4914F6CDD1Dull;
static uint64_t rng(void)
{
    rng_state ^= rng_state << 13;
    rng_state ^= rng_state >> 7;
    rng_state ^= rng_state << 17;
    return rng_state;
}

#define BENCH_BUF_PAGES 1024 /* 4 MiB */
#define BENCH_RANDOM 2000
#define BENCH_QD 32

void storage_bench(const char *volume_name)
{
    struct volume *v = volume_find(volume_name);
    if (!v) {
        kprintf("bench: no volume %s (see lsblk)\n", volume_name);
        return;
    }
    const struct blk_ops *ops;
    struct disk *raw = cache_raw(v->disk, &ops);
    uint8_t *buf = page_alloc(BENCH_BUF_PAGES);
    if (!buf) {
        kprintf("bench: out of memory\n");
        return;
    }
    uint64_t total = v->sectors < 131072 ? v->sectors : 131072; /* 64 MiB */
    uint32_t chunk = BENCH_BUF_PAGES * PAGE_SIZE / SECTOR_SIZE;
    kprintf("bench %s (%u MiB volume):\n", volume_name, v->sectors >> 11);

    /* Sequential, 4 MiB requests, straight to the driver. */
    uint64_t t = blk_time_us();
    for (uint64_t s = 0; s < total; s += chunk) {
        uint32_t n = total - s < chunk ? (uint32_t)(total - s) : chunk;
        if (raw->read(raw, v->start + s, n, buf)) {
            kprintf("  read error\n");
            goto out;
        }
    }
    print_rate("sequential read, 4 MiB requests", total * SECTOR_SIZE, blk_time_us() - t);

    /* Sequential 4 KiB reads through the cache (readahead). */
    if (v->disk != raw) {
        uint64_t n16 = total < 32768 ? total : 32768; /* 16 MiB */
        cache_drop(v->disk);
        t = blk_time_us();
        for (uint64_t s = 0; s + 8 <= n16; s += 8)
            if (v->disk->read(v->disk, v->start + s, 8, buf)) {
                kprintf("  read error\n");
                goto out;
            }
        print_rate("sequential 4 KiB reads via cache", (n16 & ~7ull) * SECTOR_SIZE, blk_time_us() - t);
        cache_drop(v->disk);
    }

    /* Random 4 KiB reads, one at a time. */
    uint64_t slots = total / 8;
    t = blk_time_us();
    for (int i = 0; i < BENCH_RANDOM; i++)
        if (raw->read(raw, v->start + rng() % slots * 8, 8, buf)) {
            kprintf("  read error\n");
            goto out;
        }
    uint64_t us = blk_time_us() - t;
    kprintf("  random 4 KiB reads, QD1: %u IOPS (%u us each)\n",
            (uint64_t)BENCH_RANDOM * 1000000 / (us ? us : 1), us / BENCH_RANDOM);

    /* Random 4 KiB reads, 32 at a time. */
    if (ops && ops->batch) {
        struct blk_req reqs[BENCH_QD];
        t = blk_time_us();
        for (int i = 0; i < BENCH_RANDOM; i += BENCH_QD) {
            for (int k = 0; k < BENCH_QD; k++) {
                reqs[k].lba = v->start + rng() % slots * 8;
                reqs[k].count = 8;
                reqs[k].write = 0;
                reqs[k].buf = buf + (size_t)k * 4096;
            }
            if (ops->batch(raw, reqs, BENCH_QD)) {
                kprintf("  read error\n");
                goto out;
            }
        }
        us = blk_time_us() - t;
        uint64_t done = (BENCH_RANDOM + BENCH_QD - 1) / BENCH_QD * BENCH_QD;
        kprintf("  random 4 KiB reads, QD%u: %u IOPS\n", (uint64_t)BENCH_QD,
                done * 1000000 / (us ? us : 1));
    }
out:
    page_free(buf, BENCH_BUF_PAGES);
}
