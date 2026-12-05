/* Block layer internals shared by the disk drivers (ahci.c, nvme.c, ide.c)
   and the block cache (cache.c). */
#ifndef BLK_H
#define BLK_H

#include "storage.h"

/* One request of a batch, in 512-byte sectors. */
struct blk_req {
    uint64_t lba;
    uint32_t count;
    int write;
    void *buf;
    int status; /* set by the driver: 0 ok, -1 failed */
};

/* Optional extra operations of a raw driver disk. */
struct blk_ops {
    /* Makes all completed writes durable (device write cache flush). */
    int (*flush)(struct disk *raw);
    /* Runs all requests, as many at once as the device can (NCQ, NVMe queues).
       Requests must not overlap. Returns 0 if every request succeeded. */
    int (*batch)(struct disk *raw, struct blk_req *reqs, uint32_t n);
};

/* cache.c : write-back LRU block cache in front of every driver disk.
   cache_wrap returns a disk with the same interface; register that one.
   Its write() goes straight to the device (and updates cached copies);
   cache_write_deferred() only dirties cached blocks until the next barrier. */
struct disk *cache_wrap(struct disk *raw, const struct blk_ops *ops);
struct disk *cache_raw(struct disk *d, const struct blk_ops **ops); /* d itself if not wrapped */
int cache_write_deferred(struct disk *d, uint64_t lba, uint32_t count, const void *buf);
int cache_barrier(struct disk *d);  /* write back d's dirty blocks, then flush the device */
int cache_sync(void);               /* cache_barrier on every wrapped disk */
int disk_flush_all(void);           /* same as cache_sync */
void cache_drop(struct disk *d);    /* forget clean blocks of d (benchmarks) */
void storage_bench(const char *volume_name);

/* Generic 512-byte sector translation for devices with larger logical
   blocks: xfer() moves whole device blocks; bounce holds one block. */
typedef int (*blk_xfer_fn)(struct disk *raw, uint64_t block, uint32_t blocks, void *buf, int write);
int blk_rw512(struct disk *raw, uint32_t spb, uint8_t *bounce, blk_xfer_fn xfer,
              uint64_t lba, uint32_t count, void *buf, int write);

/* Time, from the TSC calibrated against the ACPI PM timer (never the
   kernel timer). blk_time_init is idempotent and cheap after the first call. */
void blk_time_init(void);
uint64_t blk_time_us(void);
extern uint64_t blk_tsc_per_ms;     /* 0 until calibrated; 5e6 if no PM timer */

/* Timeouts: TSC based, plus a spin count (at least 1 ns per iteration) so a
   broken TSC cannot hang us either. */
struct deadline {
    uint64_t tsc, spins;
};
static __inline void deadline_set(struct deadline *d, uint32_t ms)
{
    blk_time_init();
    d->tsc = __rdtsc() + (uint64_t)ms * blk_tsc_per_ms;
    d->spins = (uint64_t)ms * 1000000 + 1;
}
static __inline int deadline_passed(struct deadline *d)
{
    _mm_pause();
    return __rdtsc() > d->tsc || --d->spins == 0;
}
static __inline void delay_us(uint32_t us)
{
    blk_time_init();
    uint64_t end = __rdtsc() + (uint64_t)us * blk_tsc_per_ms / 1000 + 1;
    for (uint64_t spins = (uint64_t)us * 1000 + 1; __rdtsc() < end && --spins;)
        _mm_pause();
}

/* ide.c */
void ide_init(void);

#endif
