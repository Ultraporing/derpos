/* exFAT, after Microsoft's "exFAT file system specification" (section numbers
   in the comments refer to it). Reads everything; creates, overwrites and
   removes files and directories only when mounted with -w. */
#include "storage.h"

#define ENTRY_BITMAP 0x81 /* 7.1 */
#define ENTRY_UPCASE 0x82 /* 7.2 */
#define ENTRY_FILE   0x85 /* 7.4 */
#define ENTRY_STREAM 0xC0 /* 7.6 */
#define ENTRY_NAME   0xC1 /* 7.7 */
#define IN_USE       0x80 /* 6.2.1.4 */
#define BENIGN       0x20 /* 6.2.1.2 TypeImportance */
#define SECONDARY    0x40 /* 6.2.1.3 TypeCategory */

#define ATTR_READ_ONLY 0x01 /* 7.4.4 */
#define ATTR_DIR       0x10
#define ATTR_ARCHIVE   0x20

#define FLAG_ALLOC 0x01 /* 6.4.2 AllocationPossible */
#define FLAG_NOFAT 0x02 /* 6.4.2 NoFatChain */

#define VOL_DIRTY        0x0002 /* 3.1.13.2 */
#define VOL_CLEAR_TO_ZERO 0x0008 /* 3.1.13.4 */

#define FAT_EOC 0xFFFFFFFFu /* 4.1.3 */
#define MAX_DIR_BYTES (256u * 1024 * 1024) /* 7.6.7 */
#define MAX_RUN 2048 /* sectors per disk request */
/* No clock driver yet: fixed 2026-01-01 00:00:00 (7.4.8), marked as UTC (7.4.10). */
#define FIXED_TIME 0x5C210000u
#define FIXED_UTC  0x80

static struct {
    struct volume *vol;
    int writable;
    int broken;       /* a write failed halfway: the volume stays marked dirty */
    int inconsistent; /* inside a multi-step metadata update */
    uint32_t shift;   /* exFAT sector -> 512-byte sectors (log2) */
    uint32_t cluster_shift; /* log2 of cluster size in bytes */
    uint32_t cluster_bytes;
    uint64_t fat_start, heap_start; /* volume-relative 512-byte sectors */
    uint32_t clusters, root;
    uint64_t root_size;
    uint16_t *upcase;          /* 65536 entries */
    uint32_t *bitmap_clusters; /* clusters of the active allocation bitmap */
    uint32_t bitmap_count;
} fs;

/* One-sector caches. FAT and bitmap are written back (FAT first, see 8.1);
   directory sectors are written through. */
struct cache {
    uint64_t sector;
    int valid, dirty;
    uint8_t buf[SECTOR_SIZE];
};
static struct cache fatc, bmc, dirc;
static uint8_t tmp[SECTOR_SIZE];
static uint8_t zeros[8 * SECTOR_SIZE];

/* Walk cache for FAT chains: the last cluster index looked up in a chain. */
static struct {
    uint32_t first, index, cluster;
    int valid;
} walk;

/* A data stream: a directory or file content (7.6), or the root directory. */
struct stream {
    uint32_t first;
    int nofat;
    uint64_t size;
};

struct entry {
    uint16_t name[255];
    uint32_t name_len;
    uint16_t attr;
    uint8_t flags; /* GeneralSecondaryFlags of the stream extension */
    uint32_t first;
    uint64_t size, valid;
    int is_root;
    /* Position of the entry set: containing directory, first entry, entry count. */
    struct stream dir;
    uint32_t index, count;
};

static uint16_t rd16(const uint8_t *p) { return *(const uint16_t *)p; }
static uint32_t rd32(const uint8_t *p) { return *(const uint32_t *)p; }
static uint64_t rd64(const uint8_t *p) { return *(const uint64_t *)p; }
static void wr16(uint8_t *p, uint32_t v) { *(uint16_t *)p = (uint16_t)v; }
static void wr32(uint8_t *p, uint32_t v) { *(uint32_t *)p = v; }
static void wr64(uint8_t *p, uint64_t v) { *(uint64_t *)p = v; }

/* ---- sector I/O ---- */

static int vol_read(uint64_t sector, uint32_t count, void *buf)
{
    if (sector >= fs.vol->sectors || count > fs.vol->sectors - sector)
        return -1;
    return fs.vol->disk->read(fs.vol->disk, fs.vol->start + sector, count, buf);
}

/* Never writes the boot region; only set_volume_dirty touches sector 0. */
static int vol_write(uint64_t sector, uint32_t count, const void *buf)
{
    if (!fs.writable || sector < fs.fat_start || sector >= fs.vol->sectors ||
        count > fs.vol->sectors - sector)
        return -1;
    if (dirc.valid && dirc.sector >= sector && dirc.sector < sector + count && buf != dirc.buf)
        dirc.valid = 0;
    return fs.vol->disk->write(fs.vol->disk, fs.vol->start + sector, count, buf);
}

static int cache_flush(struct cache *c)
{
    if (c->valid && c->dirty) {
        if (vol_write(c->sector, 1, c->buf))
            return -1;
        c->dirty = 0;
    }
    return 0;
}

static int cache_load(struct cache *c, uint64_t sector)
{
    if (c->valid && c->sector == sector)
        return 0;
    if (cache_flush(c))
        return -1;
    c->valid = 0;
    if (vol_read(sector, 1, c->buf))
        return -1;
    c->sector = sector;
    c->valid = 1;
    return 0;
}

static int flush_all(void)
{
    return cache_flush(&fatc) || cache_flush(&bmc) ? -1 : 0;
}

static void drop_caches(void)
{
    fatc.valid = bmc.valid = dirc.valid = 0;
    fatc.dirty = bmc.dirty = 0;
    walk.valid = 0;
}

/* Reads or writes `bytes` at a sector; a partial last sector goes through tmp
   (zero-padded when writing). */
static int io_run(uint64_t sector, uint64_t bytes, uint8_t *buf, int write)
{
    uint64_t full = bytes / SECTOR_SIZE;
    while (full) {
        uint32_t n = full < MAX_RUN ? (uint32_t)full : MAX_RUN;
        if (write ? vol_write(sector, n, buf) : vol_read(sector, n, buf))
            return -1;
        sector += n;
        buf += (size_t)n * SECTOR_SIZE;
        full -= n;
    }
    uint32_t rest = (uint32_t)(bytes % SECTOR_SIZE);
    if (rest) {
        if (write) {
            memset(tmp, 0, sizeof(tmp));
            memcpy(tmp, buf, rest);
            return vol_write(sector, 1, tmp);
        }
        if (vol_read(sector, 1, tmp))
            return -1;
        memcpy(buf, tmp, rest);
    }
    return 0;
}

/* ---- clusters and the FAT (4.1) ---- */

static int valid_cluster(uint32_t c) { return c >= 2 && c - 2 < fs.clusters; }

static uint64_t cluster_sector(uint32_t c)
{
    return fs.heap_start + ((uint64_t)(c - 2) << (fs.cluster_shift - 9));
}

static uint32_t clusters_for(uint64_t bytes)
{
    return (uint32_t)((bytes + fs.cluster_bytes - 1) >> fs.cluster_shift);
}

static int fat_get(uint32_t c, uint32_t *value)
{
    if (!valid_cluster(c) || cache_load(&fatc, fs.fat_start + c / 128))
        return -1;
    *value = rd32(fatc.buf + (c % 128) * 4);
    return 0;
}

static int fat_set(uint32_t c, uint32_t value)
{
    if (!valid_cluster(c) || cache_load(&fatc, fs.fat_start + c / 128))
        return -1;
    wr32(fatc.buf + (c % 128) * 4, value);
    fatc.dirty = 1;
    walk.valid = 0;
    return 0;
}

/* Cluster number `index` of a stream (6.3.4.2: NoFatChain = contiguous). */
static int stream_cluster(const struct stream *s, uint32_t index, uint32_t *out)
{
    if (!valid_cluster(s->first) || index >= clusters_for(s->size))
        return -1;
    if (s->nofat) {
        if ((uint64_t)s->first + index - 2 >= fs.clusters)
            return -1;
        *out = s->first + index;
        return 0;
    }
    uint32_t c = s->first, i = 0;
    if (walk.valid && walk.first == s->first && walk.index <= index) {
        c = walk.cluster;
        i = walk.index;
    }
    for (; i < index; i++)
        if (fat_get(c, &c) || !valid_cluster(c))
            return -1; /* chain ends early, or bad cluster (4.1.3) */
    walk.first = s->first;
    walk.index = index;
    walk.cluster = c;
    walk.valid = 1;
    *out = c;
    return 0;
}

/* Reads the first `valid` bytes of a stream into buf, merging adjacent clusters. */
static int read_stream(const struct stream *s, uint64_t valid, uint8_t *buf)
{
    uint32_t n = clusters_for(valid);
    uint64_t run_sector = 0, run_bytes = 0, done = 0;
    uint8_t *run_buf = buf;
    for (uint32_t i = 0; i < n; i++) {
        uint32_t c;
        if (stream_cluster(s, i, &c))
            return -1;
        uint64_t bytes = valid - done < fs.cluster_bytes ? valid - done : fs.cluster_bytes;
        uint64_t sector = cluster_sector(c);
        if (run_bytes && run_sector + run_bytes / SECTOR_SIZE == sector &&
            run_bytes < (uint64_t)MAX_RUN * SECTOR_SIZE) {
            run_bytes += bytes;
        } else {
            if (run_bytes && io_run(run_sector, run_bytes, run_buf, 0))
                return -1;
            run_sector = sector;
            run_bytes = bytes;
            run_buf = buf + done;
        }
        done += bytes;
    }
    return run_bytes ? io_run(run_sector, run_bytes, run_buf, 0) : 0;
}

/* ---- allocation bitmap (7.1) ---- */

static int bitmap_sector(uint32_t c, uint64_t *sector, uint32_t *bit)
{
    if (!valid_cluster(c))
        return -1;
    uint32_t byte = (c - 2) / 8, index = byte >> fs.cluster_shift;
    if (index >= fs.bitmap_count)
        return -1;
    uint32_t within = byte & (fs.cluster_bytes - 1);
    *sector = cluster_sector(fs.bitmap_clusters[index]) + within / SECTOR_SIZE;
    *bit = (within % SECTOR_SIZE) * 8 + (c - 2) % 8;
    return 0;
}

static int bitmap_get(uint32_t c, int *used)
{
    uint64_t sector;
    uint32_t bit;
    if (bitmap_sector(c, &sector, &bit) || cache_load(&bmc, sector))
        return -1;
    *used = (bmc.buf[bit / 8] >> (bit % 8)) & 1;
    return 0;
}

static int bitmap_set(uint32_t c, int used)
{
    uint64_t sector;
    uint32_t bit;
    /* 8.1: the FAT is written before the bitmap. */
    if (cache_flush(&fatc) || bitmap_sector(c, &sector, &bit) || cache_load(&bmc, sector))
        return -1;
    if (used)
        bmc.buf[bit / 8] |= (uint8_t)(1 << (bit % 8));
    else
        bmc.buf[bit / 8] &= (uint8_t)~(1 << (bit % 8));
    bmc.dirty = 1;
    return 0;
}

/* Finds n free clusters: a contiguous run if there is one (contig = 1),
   else the first n free ones. Changes nothing on disk. */
static const char *find_free(uint32_t n, uint32_t *list, int *contig)
{
    uint32_t run = 0, found = 0;
    int used;
    for (uint32_t c = 2; c - 2 < fs.clusters; c++) {
        if (bitmap_get(c, &used))
            return "I/O error";
        run = used ? 0 : run + 1;
        if (run == n) {
            for (uint32_t i = 0; i < n; i++)
                list[i] = c - n + 1 + i;
            *contig = 1;
            return NULL;
        }
    }
    for (uint32_t c = 2; c - 2 < fs.clusters && found < n; c++) {
        if (bitmap_get(c, &used))
            return "I/O error";
        if (!used)
            list[found++] = c;
    }
    *contig = 0;
    return found == n ? NULL : "disk full";
}

/* Marks clusters as used: the FAT chain first (unless contiguous), then the bitmap. */
static int commit_clusters(const uint32_t *list, uint32_t n, int contig)
{
    for (uint32_t i = 0; i < n && !contig; i++)
        if (fat_set(list[i], i + 1 < n ? list[i + 1] : FAT_EOC))
            return -1;
    for (uint32_t i = 0; i < n; i++)
        if (bitmap_set(list[i], 1))
            return -1;
    return flush_all();
}

/* Releases a stream's clusters: FAT entries (only for chains), then bitmap bits. */
static int free_stream(const struct stream *s)
{
    uint32_t n = clusters_for(s->size), c = s->first;
    if (!n || !valid_cluster(c))
        return 0;
    if (s->nofat && (uint64_t)c - 2 + n > fs.clusters)
        return -1;
    for (uint32_t i = 0; i < n; i++) {
        uint32_t next = c + 1;
        if (!s->nofat && (fat_get(c, &next) || fat_set(c, 0)))
            return -1;
        if (bitmap_set(c, 0))
            return -1;
        if (i + 1 < n && !valid_cluster(next))
            return -1;
        c = next;
    }
    return flush_all();
}

/* ---- names ---- */

static const uint8_t cp437_umlaut[7] = { 0x84, 0x94, 0x81, 0x8E, 0x99, 0x9A, 0xE1 };
static const uint16_t utf16_umlaut[7] = { 0xE4, 0xF6, 0xFC, 0xC4, 0xD6, 0xDC, 0xDF };

static void name_to_cp437(const uint16_t *name, uint32_t len, char *out)
{
    uint32_t o = 0;
    for (uint32_t i = 0; i < len; i++) {
        uint16_t c = name[i];
        char mapped = '?';
        if (c >= 0x20 && c < 0x80)
            mapped = (char)c;
        for (int k = 0; k < 7; k++)
            if (c == utf16_umlaut[k])
                mapped = (char)cp437_umlaut[k];
        if (c >= 0xD800 && c < 0xDC00 && i + 1 < len && name[i + 1] >= 0xDC00 && name[i + 1] < 0xE000)
            i++; /* surrogate pair: one character */
        out[o++] = mapped;
    }
    out[o] = 0;
}

/* Shell bytes (CP437) -> UTF-16. Returns the length, or 0 if not representable. */
static uint32_t name_from_cp437(const char *s, size_t len, uint16_t out[255])
{
    if (!len || len > 255)
        return 0;
    for (size_t i = 0; i < len; i++) {
        uint8_t c = (uint8_t)s[i];
        if (c < 0x80) {
            out[i] = c;
            continue;
        }
        out[i] = 0;
        for (int k = 0; k < 7; k++)
            if (c == cp437_umlaut[k])
                out[i] = utf16_umlaut[k];
        if (!out[i])
            return 0;
    }
    return (uint32_t)len;
}

/* 7.7.3, Table 35, and the reserved names "." and "..". */
static int name_allowed(const uint16_t *name, uint32_t len)
{
    if ((len == 1 && name[0] == '.') || (len == 2 && name[0] == '.' && name[1] == '.'))
        return 0;
    for (uint32_t i = 0; i < len; i++) {
        uint16_t c = name[i];
        if (c < 0x20 || c == '"' || c == '*' || c == '/' || c == ':' || c == '<' ||
            c == '>' || c == '?' || c == '\\' || c == '|')
            return 0;
    }
    return 1;
}

static int name_equal(const struct entry *e, const uint16_t *name, uint32_t len)
{
    if (e->name_len != len)
        return 0;
    for (uint32_t i = 0; i < len; i++)
        if (fs.upcase[e->name[i]] != fs.upcase[name[i]])
            return 0;
    return 1;
}

static uint16_t rotate_add16(uint16_t sum, uint8_t byte)
{
    return (uint16_t)(((sum & 1) ? 0x8000 : 0) + (sum >> 1) + byte);
}

/* 7.6.4, Figure 4: over the up-cased name, little-endian bytes. */
static uint16_t name_hash(const uint16_t *name, uint32_t len)
{
    uint16_t hash = 0;
    for (uint32_t i = 0; i < len; i++) {
        uint16_t u = fs.upcase[name[i]];
        hash = rotate_add16(hash, (uint8_t)u);
        hash = rotate_add16(hash, (uint8_t)(u >> 8));
    }
    return hash;
}

/* 6.3.3, Figure 2: bytes 2 and 3 of the primary entry are skipped. */
static uint16_t set_checksum_add(uint16_t sum, const uint8_t raw[32], int primary)
{
    for (int i = 0; i < 32; i++)
        if (!primary || (i != 2 && i != 3))
            sum = rotate_add16(sum, raw[i]);
    return sum;
}

/* ---- directories ---- */

static struct stream entry_stream(const struct entry *e)
{
    struct stream s;
    if (e->is_root) {
        s.first = fs.root;
        s.nofat = 0;
        s.size = fs.root_size;
    } else {
        s.first = e->first;
        s.nofat = (e->flags & FLAG_NOFAT) != 0;
        s.size = e->size;
    }
    return s;
}

static int dir_locate(const struct stream *d, uint32_t index, uint64_t *sector, uint32_t *offset)
{
    uint64_t byte = (uint64_t)index * 32;
    uint32_t c;
    if (byte + 32 > d->size || stream_cluster(d, (uint32_t)(byte >> fs.cluster_shift), &c))
        return -1;
    uint32_t within = (uint32_t)(byte & (fs.cluster_bytes - 1));
    *sector = cluster_sector(c) + within / SECTOR_SIZE;
    *offset = within % SECTOR_SIZE;
    return 0;
}

static int dir_get(const struct stream *d, uint32_t index, uint8_t raw[32])
{
    uint64_t sector;
    uint32_t offset;
    if (dir_locate(d, index, &sector, &offset) || cache_load(&dirc, sector))
        return -1;
    memcpy(raw, dirc.buf + offset, 32);
    return 0;
}

/* Directory entries are written after pending FAT and bitmap changes (8.1). */
static int dir_put(const struct stream *d, uint32_t index, const uint8_t raw[32])
{
    uint64_t sector;
    uint32_t offset;
    if (flush_all() || dir_locate(d, index, &sector, &offset) || cache_load(&dirc, sector))
        return -1;
    memcpy(dirc.buf + offset, raw, 32);
    if (vol_write(sector, 1, dirc.buf)) {
        dirc.valid = 0;
        return -1;
    }
    return 0;
}

static uint32_t dir_entries(const struct stream *d)
{
    return (uint32_t)(d->size / 32);
}

/* Reads the next valid File entry set (7.4, 7.6, 7.7) at or after *index.
   Returns 1 if one was found, 0 at the end of the directory (6.2.1: type 00h). */
static int dir_next(const struct stream *d, uint32_t *index, struct entry *e)
{
    uint8_t raw[32];
    uint32_t total = dir_entries(d);
    while (*index < total) {
        uint32_t at = (*index)++;
        if (dir_get(d, at, raw) || raw[0] == 0)
            return 0;
        if (raw[0] != ENTRY_FILE)
            continue; /* deleted, other primary, or a stray secondary entry */
        uint32_t count = (uint32_t)raw[1] + 1;
        uint16_t expect = rd16(raw + 2), sum = set_checksum_add(0, raw, 1);
        if (count < 3 || count > total - at)
            continue;
        e->attr = rd16(raw + 4);

        if (dir_get(d, at + 1, raw) || raw[0] != ENTRY_STREAM)
            continue;
        sum = set_checksum_add(sum, raw, 0);
        e->flags = raw[1];
        e->name_len = raw[3];
        e->valid = rd64(raw + 8);
        e->first = rd32(raw + 20);
        e->size = rd64(raw + 24);
        uint32_t names = (e->name_len + 14) / 15;
        if (!e->name_len || names + 2 > count)
            continue;

        int ok = 1, critical_unknown = 0;
        for (uint32_t k = 2; k < count && ok; k++) {
            if (dir_get(d, at + k, raw) || (raw[0] & (IN_USE | SECONDARY)) != (IN_USE | SECONDARY)) {
                ok = 0;
                break;
            }
            sum = set_checksum_add(sum, raw, 0);
            if (k < names + 2) {
                if (raw[0] != ENTRY_NAME)
                    ok = 0;
                for (uint32_t j = 0; j < 15; j++)
                    if ((k - 2) * 15 + j < e->name_len)
                        e->name[(k - 2) * 15 + j] = rd16(raw + 2 + j * 2);
            } else if (!(raw[0] & BENIGN)) {
                critical_unknown = 1; /* 6.4.1.2: unrecognized critical secondary */
            }
        }
        if (!ok || sum != expect)
            continue; /* damaged set: skip only its first entry */
        *index = at + count;
        if (critical_unknown)
            continue;
        if (!(e->flags & FLAG_ALLOC)) {
            e->first = 0;
            e->size = e->valid = 0;
        }
        if (e->attr & ATTR_DIR)
            e->valid = e->size; /* 7.6.5 */
        if (e->valid > e->size)
            e->valid = e->size;
        e->is_root = 0;
        e->dir = *d;
        e->index = at;
        e->count = count;
        return 1;
    }
    return 0;
}

static int dir_find(const struct stream *d, const uint16_t *name, uint32_t len, struct entry *e)
{
    uint32_t index = 0;
    while (dir_next(d, &index, e))
        if (name_equal(e, name, len))
            return 1;
    return 0;
}

static void root_entry(struct entry *e)
{
    memset(e, 0, sizeof(*e));
    e->is_root = 1;
    e->attr = ATTR_DIR;
}

/* Paths are absolute and normalized ("/", "/a/b"). */
static const char *resolve(const char *path, struct entry *e)
{
    uint16_t name[255];
    root_entry(e);
    while (*path) {
        while (*path == '/')
            path++;
        size_t len = 0;
        while (path[len] && path[len] != '/')
            len++;
        if (!len)
            break;
        if (!(e->attr & ATTR_DIR))
            return "not a directory";
        uint32_t n = name_from_cp437(path, len, name);
        struct stream s = entry_stream(e);
        if (!n || !dir_find(&s, name, n, e))
            return "not found";
        path += len;
    }
    return NULL;
}

/* Splits a path into its parent directory entry and the final name. */
static const char *resolve_parent(const char *path, struct entry *parent, uint16_t name[255],
                                  uint32_t *name_len)
{
    char buf[256];
    size_t len = 0, cut = 0;
    for (; path[len]; len++)
        if (path[len] == '/')
            cut = len;
    if (len >= sizeof(buf) || !path[cut + 1])
        return "invalid path";
    memcpy(buf, path, cut);
    buf[cut] = 0;
    const char *err = resolve(buf, parent);
    if (err)
        return err;
    if (!(parent->attr & ATTR_DIR))
        return "not a directory";
    *name_len = name_from_cp437(path + cut + 1, len - cut - 1, name);
    if (!*name_len)
        return "name too long or with characters exFAT driver cannot store";
    if (!name_allowed(name, *name_len))
        return "invalid name";
    return NULL;
}

/* ---- mount ---- */

static void exfat_unmount(void)
{
    if (fs.upcase)
        kfree(fs.upcase);
    if (fs.bitmap_clusters)
        kfree(fs.bitmap_clusters);
    memset(&fs, 0, sizeof(fs));
    drop_caches();
}

static uint32_t rotate_add32(uint32_t sum, uint8_t byte)
{
    return ((sum & 1) ? 0x80000000u : 0) + (sum >> 1) + byte;
}

/* 3.4, Figure 1: checksum over boot sectors 0-10, compared with sector 11. */
static int boot_checksum_ok(uint32_t bytes_per_sector)
{
    uint32_t sum = 0, per = bytes_per_sector / SECTOR_SIZE;
    for (uint32_t s = 0; s < 11 * per; s++) {
        if (vol_read(s, 1, tmp))
            return 0;
        for (uint32_t i = 0; i < SECTOR_SIZE; i++) {
            uint32_t at = s * SECTOR_SIZE + i;
            if (at != 106 && at != 107 && at != 112)
                sum = rotate_add32(sum, tmp[i]);
        }
    }
    for (uint32_t s = 0; s < per; s++) {
        if (vol_read(11 * per + s, 1, tmp))
            return 0;
        for (uint32_t i = 0; i < SECTOR_SIZE; i += 4)
            if (rd32(tmp + i) != sum)
                return 0;
    }
    return 1;
}

/* 7.2.5: identity mappings, overwritten by the (possibly compressed) table. */
static int load_upcase(uint32_t first, uint64_t size, uint32_t checksum)
{
    for (uint32_t i = 0; i < 65536; i++)
        fs.upcase[i] = (uint16_t)i;
    if (!size || size > 2 * 65536 || (size & 1) || !valid_cluster(first))
        return -1;
    uint8_t *raw = kmalloc((size_t)clusters_for(size) * fs.cluster_bytes);
    if (!raw)
        return -1;
    struct stream s = { first, 0, size };
    int err = read_stream(&s, size, raw);
    uint32_t sum = 0;
    for (uint64_t i = 0; i < size && !err; i++)
        sum = rotate_add32(sum, raw[i]); /* 7.2.2, Figure 3 */
    if (!err && sum == checksum) {
        uint32_t at = 0;
        for (uint32_t i = 0; i < size / 2 && at < 65536; i++) {
            uint16_t v = rd16(raw + i * 2);
            if (v == 0xFFFF && i + 1 < size / 2) {
                at += rd16(raw + ++i * 2); /* run of identity mappings */
            } else {
                fs.upcase[at++] = v;
            }
        }
    } else {
        err = -1;
    }
    kfree(raw);
    if (err) /* keep a usable ASCII table for reading */
        for (uint32_t i = 0; i < 65536; i++)
            fs.upcase[i] = (uint16_t)(i >= 'a' && i <= 'z' ? i - 32 : i);
    return err;
}

static const char *exfat_mount(struct volume *v, int writable)
{
    uint8_t s[SECTOR_SIZE];
    const char *err = "damaged exFAT volume";
    exfat_unmount();
    fs.vol = v;
    fs.fat_start = 1; /* lets vol_write refuse the boot region until set up */
    if (vol_read(0, 1, s)) {
        fs.vol = NULL;
        return "I/O error";
    }
    /* 3.1.2 FileSystemName, 3.1.3 MustBeZero */
    int zero = 1;
    for (int i = 11; i < 64; i++)
        zero &= s[i] == 0;
    if (memcmp_exfat:;
    0)
        ;
    return err;
}
