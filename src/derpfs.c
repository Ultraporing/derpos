/* DerpFS, the native DerpOS filesystem (docs/derpfs.md).
   One copy-on-write B+tree holds all metadata. Every operation is one
   transaction that writes only to free blocks and then switches atomically
   to the new state by writing one of two alternating superblocks. All
   metadata blocks carry a CRC32C, every data extent a CRC32C of its blocks.
   Every on-disk value is treated as untrusted. */
#include "storage.h"

#define BS          4096u
#define SPB         (BS / SECTOR_SIZE)
#define HDR         32u
#define MAGIC       0x46505244u /* "DRPF" */
#define T_SUPER     1
#define T_NODE      2
#define T_BITMAP    3
#define BMB_BYTES   (BS - HDR)
#define BMB_BITS    (BMB_BYTES * 8)
#define AREA0       16
#define MAX_HEIGHT  8
#define MAX_PTRS    ((BS - HDR) / 32)
#define MAX_VALUE   1100
#define INLINE_MAX  1024
#define MAX_EXTENT  256
#define ROOT_OID    256
#define KIND_FILE   1
#define KIND_DIR    2
#define I_INODE     1ull
#define I_DIRENT    2ull
#define I_INLINE    3ull
#define I_EXTENT    4ull
#define OFF_MASK    0x00FFFFFFFFFFFFFFull
#define INODE_SIZE  48
#define CACHE_SIZE  512
#define MAX_BLOCKS  (1ull << 34) /* 64 TiB; the bitmaps must also fit in memory */

static const uint8_t fs_magic[8] = { 'D', 'e', 'r', 'p', 'F', 'S', 0, 0 };

struct key { uint64_t oid, x; };

struct cache_entry {
    uint64_t block;
    uint8_t *buf;
    uint32_t stamp;
    uint8_t valid, dirty;
};

/* The tree's mutable state; `committed` mirrors the newest superblock. */
struct state {
    uint64_t root, root_gen, next_oid, used;
    uint32_t height;
};

static struct {
    struct volume *vol;
    int writable, failed;
    uint64_t total, fixed, gen, txn, cursor;
    uint32_t nb, slot, summary;
    uint8_t uuid[16], label[32];
    struct state work, committed;
    /* Bitmaps: working copy and the content of both on-disk areas. */
    uint8_t *bits, *area[2];
    uint32_t *area_crc[2];
    int area_valid[2];
    uint64_t bitmap_pages;
    /* Blocks freed by the running transaction: released at commit. */
    struct { uint64_t start, count; } *pending;
    uint32_t npending, cap_pending;
    struct cache_entry cache[CACHE_SIZE];
    uint8_t *cache_mem;
    uint32_t clock;
} fs;

static const char *error;  /* reason for the last -1 return */
static const char disk_full[] = "disk full";
static uint8_t scratch[BS];
static uint8_t super_buf[2][BS];
static uint32_t crc_table[256];

/* ------------------------------------------------------------ helpers */

static uint16_t rd16(const uint8_t *p) { return *(const uint16_t *)p; }
static uint32_t rd32(const uint8_t *p) { return *(const uint32_t *)p; }
static uint64_t rd64(const uint8_t *p) { return *(const uint64_t *)p; }
static void wr16(uint8_t *p, uint32_t v) { *(uint16_t *)p = (uint16_t)v; }
static void wr32(uint8_t *p, uint32_t v) { *(uint32_t *)p = v; }
static void wr64(uint8_t *p, uint64_t v) { *(uint64_t *)p = v; }

static int same(const void *a, const void *b, size_t n)
{
    const uint8_t *x = a, *y = b;
    while (n--)
        if (*x++ != *y++)
            return 0;
    return 1;
}

static void move(void *dst, const void *src, size_t n)
{
    uint8_t *d = dst;
    const uint8_t *s = src;
    if (d < s) {
        while (n--)
            *d++ = *s++;
    } else {
        while (n--)
            d[n] = s[n];
    }
}

static int fail(const char *why)
{
    if (!error)
        error = why;
    return -1;
}

static void crc_init(void)
{
    for (uint32_t i = 0; i < 256; i++) {
        uint32_t c = i;
        for (int j = 0; j < 8; j++)
            c = (c & 1) ? (c >> 1) ^ 0x82F63B78u : c >> 1;
        crc_table[i] = c;
    }
}

static uint32_t crc_update(uint32_t crc, const void *data, size_t n)
{
    const uint8_t *p = data;
    while (n--)
        crc = crc_table[(crc ^ *p++) & 0xFF] ^ (crc >> 8);
    return crc;
}

static uint32_t crc32c(const void *data, size_t n) { return ~crc_update(~0u, data, n); }

/* Fills in the header and checksum of a metadata block. */
static void seal(uint8_t *b, uint64_t block, uint64_t gen, int type)
{
    wr32(b, MAGIC);
    wr32(b + 4, 0);
    wr64(b + 8, block);
    wr64(b + 16, gen);
    b[24] = (uint8_t)type;
    wr32(b + 28, 0);
    wr32(b + 4, crc32c(b, BS));
}

static int block_ok(uint8_t *b, uint64_t block, int type)
{
    uint32_t stored = rd32(b + 4);
    wr32(b + 4, 0);
    uint32_t actual = crc32c(b, BS);
    wr32(b + 4, stored);
    return rd32(b) == MAGIC && stored == actual && rd64(b + 8) == block && b[24] == type;
}

static struct key mkkey(uint64_t oid, uint64_t type, uint64_t off)
{
    struct key k = { oid, type << 56 | (off & OFF_MASK) };
    return k;
}

static int kcmp(struct key a, struct key b)
{
    if (a.oid != b.oid)
        return a.oid < b.oid ? -1 : 1;
    if (a.x != b.x)
        return a.x < b.x ? -1 : 1;
    return 0;
}

static struct key rdkey(const uint8_t *p)
{
    struct key k = { rd64(p), rd64(p + 8) };
    return k;
}

static void wrkey(uint8_t *p, struct key k)
{
    wr64(p, k.oid);
    wr64(p + 8, k.x);
}

static uint32_t nitems(const uint8_t *n) { return rd16(n + 26); }
static void set_nitems(uint8_t *n, uint32_t v) { wr16(n + 26, v); }
static uint8_t *ptr_at(uint8_t *n, uint32_t i) { return n + HDR + i * 32; }

/* ------------------------------------------------------------ disk I/O */

static int vol_io(int write, uint64_t block, uint64_t count, void *buf)
{
    if (!count || count > 65536 || block >= fs.total || count > fs.total - block)
        return fail("damaged DerpFS volume (block out of range)");
    struct disk *d = fs.vol->disk;
    uint64_t lba = fs.vol->start + block * SPB;
    uint32_t sectors = (uint32_t)(count * SPB);
    if (write) {
        if (!fs.writable || block < 1)
            return fail("read-only");
        if (d->write(d, lba, sectors, buf))
            return fail("I/O error");
    } else if (d->read(d, lba, sectors, buf)) {
        return fail("I/O error");
    }
    return 0;
}

/* ------------------------------------------------------------ node cache */

static struct cache_entry *cache_find(uint64_t block)
{
    for (int i = 0; i < CACHE_SIZE; i++)
        if (fs.cache[i].valid && fs.cache[i].block == block)
            return &fs.cache[i];
    return NULL;
}

/* A free or least recently used clean entry. Dirty entries stay until commit. */
static struct cache_entry *cache_slot(void)
{
    struct cache_entry *best = NULL;
    for (int i = 0; i < CACHE_SIZE; i++) {
        struct cache_entry *e = &fs.cache[i];
        if (!e->valid)
            return e;
        if (!e->dirty && (!best || (uint32_t)(fs.clock - e->stamp) > (uint32_t)(fs.clock - best->stamp)))
            best = e;
    }
    if (!best)
        fail("transaction too large");
    else
        best->valid = 0;
    return best;
}

static void cache_forget(uint64_t start, uint64_t count)
{
    for (int i = 0; i < CACHE_SIZE; i++) {
        struct cache_entry *e = &fs.cache[i];
        if (e->valid && e->block >= start && e->block - start < count)
            e->valid = e->dirty = 0;
    }
}

/* Checks that a node's records or pointers are well-formed. */
static int node_valid(const uint8_t *n, uint32_t level)
{
    uint32_t count = nitems(n);
    if (n[25] != level)
        return 0;
    if (level) {
        if (count < 1 || count > MAX_PTRS)
            return 0;
        for (uint32_t i = 1; i < count; i++)
            if (kcmp(rdkey(n + HDR + (i - 1) * 32), rdkey(n + HDR + i * 32)) >= 0)
                return 0;
        return 1;
    }
    uint32_t pos = HDR;
    for (uint32_t i = 0; i < count; i++) {
        if (pos + 18 > BS)
            return 0;
        uint32_t len = rd16(n + pos + 16);
        if (len > MAX_VALUE || pos + 18 + len > BS)
            return 0;
        pos += 18 + len;
    }
    /* Strictly increasing keys. */
    pos = HDR;
    for (uint32_t i = 0; i + 1 < count; i++) {
        uint32_t next = pos + 18 + rd16(n + pos + 16);
        if (kcmp(rdkey(n + pos), rdkey(n + next)) >= 0)
            return 0;
        pos = next;
    }
    return 1;
}

/* Returns the cached, verified node, or NULL. */
static uint8_t *node_get(uint64_t block, uint64_t gen, uint32_t level)
{
    if (block < fs.fixed || block >= fs.total || level >= MAX_HEIGHT) {
        fail("damaged DerpFS volume (bad node pointer)");
        return NULL;
    }
    struct cache_entry *e = cache_find(block);
    if (!e) {
        if (!(e = cache_slot()))
            return NULL;
        if (vol_io(0, block, 1, e->buf))
            return NULL;
        if (!block_ok(e->buf, block, T_NODE) || !node_valid(e->buf, level)) {
            fail("damaged DerpFS volume (node checksum or structure)");
            return NULL;
        }
        e->block = block;
        e->valid = 1;
        e->dirty = 0;
    }
    if (rd64(e->buf + 16) != gen || e->buf[25] != level) {
        fail("damaged DerpFS volume (node generation)");
        return NULL;
    }
    e->stamp = ++fs.clock;
    return e->buf;
}

/* ------------------------------------------------------------ allocation */

static int bit_get(const uint8_t *map, uint64_t b) { return (map[b >> 3] >> (b & 7)) & 1; }
static void bit_put(uint8_t *map, uint64_t b, int v)
{
    if (v)
        map[b >> 3] |= (uint8_t)(1u << (b & 7));
    else
        map[b >> 3] &= (uint8_t)~(1u << (b & 7));
}

/* Free in the working bitmap and in both on-disk areas. */
static int block_free(uint64_t b)
{
    return !((fs.bits[b >> 3] | fs.area[0][b >> 3] | fs.area[1][b >> 3]) >> (b & 7) & 1);
}

static int alloc_blocks(uint64_t want, uint64_t *start, uint64_t *got)
{
    uint64_t span = fs.total - fs.fixed;
    uint64_t b = fs.cursor;
    for (uint64_t n = 0; n < span; n++, b++) {
        if (b >= fs.total || b < fs.fixed)
            b = fs.fixed;
        if (!(b & 7) && b + 8 <= fs.total &&
            (fs.bits[b >> 3] | fs.area[0][b >> 3] | fs.area[1][b >> 3]) == 0xFF) {
            n += 7;
            b += 7;
            continue;
        }
        if (!block_free(b))
            continue;
        uint64_t len = 1;
        while (len < want && b + len < fs.total && block_free(b + len))
            len++;
        for (uint64_t i = 0; i < len; i++)
            bit_put(fs.bits, b + i, 1);
        fs.work.used += len;
        cache_forget(b, len);
        fs.cursor = b + len;
        *start = b;
        *got = len;
        return 0;
    }
    return fail(disk_full);
}

/* Releases blocks of the committed state at the next commit. */
static int pend_free(uint64_t start, uint64_t count)
{
    if (start < fs.fixed || start >= fs.total || count > fs.total - start)
        return fail("damaged DerpFS volume (bad block range)");
    if (fs.npending == fs.cap_pending) {
        uint32_t cap = fs.cap_pending ? fs.cap_pending * 2 : 256;
        void *grown = kmalloc((size_t)cap * sizeof(fs.pending[0]));
        if (!grown)
            return fail("out of memory");
        if (fs.pending) {
            memcpy(grown, fs.pending, (size_t)fs.npending * sizeof(fs.pending[0]));
            kfree(fs.pending);
        }
        fs.pending = grown;
        fs.cap_pending = cap;
    }
    fs.pending[fs.npending].start = start;
    fs.pending[fs.npending].count = count;
    fs.npending++;
    return 0;
}

/* Frees a tree node: at once if this transaction wrote it, else at commit. */
static int free_node(uint64_t block, uint64_t gen)
{
    if (gen != fs.txn)
        return pend_free(block, 1);
    bit_put(fs.bits, block, 0);
    fs.work.used--;
    cache_forget(block, 1);
    return 0;
}

/* A new, empty, dirty node owned by this transaction. */
static uint8_t *node_new(uint64_t *block, uint32_t level)
{
    uint64_t b, got;
    if (alloc_blocks(1, &b, &got))
        return NULL;
    struct cache_entry *e = cache_slot();
    if (!e)
        return NULL;
    memset(e->buf, 0, BS);
    wr64(e->buf + 8, b);
    wr64(e->buf + 16, fs.txn);
    e->buf[24] = T_NODE;
    e->buf[25] = (uint8_t)level;
    e->block = b;
    e->valid = e->dirty = 1;
    e->stamp = ++fs.clock;
    *block = b;
    return e->buf;
}

/* ------------------------------------------------------------ tree: reading */

/* Byte offset of the first record with key >= k; *idx its index. */
static uint32_t leaf_find(const uint8_t *n, struct key k, uint32_t *idx, int *found)
{
    uint32_t pos = HDR, i = 0, count = nitems(n);
    *found = 0;
    for (; i < count; i++) {
        int c = kcmp(rdkey(n + pos), k);
        if (c >= 0) {
            *found = c == 0;
            break;
        }
        pos += 18 + rd16(n + pos + 16);
    }
    *idx = i;
    return pos;
}

static uint32_t leaf_end(const uint8_t *n)
{
    uint32_t pos = HDR;
    for (uint32_t i = 0; i < nitems(n); i++)
        pos += 18 + rd16(n + pos + 16);
    return pos;
}

/* Last pointer whose key is <= k, or 0. */
static uint32_t ptr_find(uint8_t *n, struct key k)
{
    uint32_t i = 0;
    while (i + 1 < nitems(n) && kcmp(rdkey(ptr_at(n, i + 1)), k) <= 0)
        i++;
    return i;
}

/* Descends to the leaf that would hold k. *bound gets the smallest separator
   greater than k seen on the way: where the next leaf starts. */
static uint8_t *descend(struct key k, struct key *bound, int *has_bound)
{
    uint64_t block = fs.work.root, gen = fs.work.root_gen;
    *has_bound = 0;
    for (uint32_t level = fs.work.height - 1;; level--) {
        uint8_t *n = node_get(block, gen, level);
        if (!n || !level)
            return n;
        uint32_t i = ptr_find(n, k);
        if (i + 1 < nitems(n)) {
            *bound = rdkey(ptr_at(n, i + 1));
            *has_bound = 1;
        }
        block = rd64(ptr_at(n, i) + 16);
        gen = rd64(ptr_at(n, i) + 24);
    }
}

/* Finds the first item with key >= k. Returns 1 found, 0 none, -1 error.
   val must hold MAX_VALUE bytes. */
static int tree_next(struct key k, struct key *found, uint8_t *val, uint32_t *len)
{
    for (uint32_t guard = 0; guard < (1u << 24); guard++) {
        struct key bound;
        int has_bound, eq;
        uint32_t idx;
        uint8_t *n = descend(k, &bound, &has_bound);
        if (!n)
            return -1;
        uint32_t pos = leaf_find(n, k, &idx, &eq);
        if (idx < nitems(n)) {
            *found = rdkey(n + pos);
            *len = rd16(n + pos + 16);
            memcpy(val, n + pos + 18, *len);
            return 1;
        }
        if (!has_bound || kcmp(bound, k) <= 0)
            return 0;
        k = bound;
    }
    return fail("damaged DerpFS volume (tree loop)");
}

/* Exact lookup. Returns 1 found, 0 not found, -1 error. */
static int tree_get(struct key k, uint8_t *val, uint32_t *len)
{
    struct key f;
    int r = tree_next(k, &f, val, len);
    return r == 1 ? !kcmp(f, k) : r;
}

/* ------------------------------------------------------------ tree: writing */

struct path {
    uint8_t *node[MAX_HEIGHT];
    uint32_t idx[MAX_HEIGHT];
};

/* Makes the child idx of parent (or the root) writable by copying it. */
static uint8_t *cow(uint8_t *parent, uint32_t idx, uint32_t level)
{
    uint64_t block = parent ? rd64(ptr_at(parent, idx) + 16) : fs.work.root;
    uint64_t gen = parent ? rd64(ptr_at(parent, idx) + 24) : fs.work.root_gen;
    if (gen == fs.txn)
        return node_get(block, gen, level);
    uint64_t copy;
    uint8_t *c = node_new(&copy, level); /* first: may evict clean nodes */
    if (!c)
        return NULL;
    uint8_t *n = node_get(block, gen, level);
    if (!n)
        return NULL;
    memcpy(c + 26, n + 26, BS - 26); /* nitems, records */
    c[24] = T_NODE;
    c[25] = (uint8_t)level;
    if (pend_free(block, 1))
        return NULL;
    if (parent) {
        wr64(ptr_at(parent, idx) + 16, copy);
        wr64(ptr_at(parent, idx) + 24, fs.txn);
    } else {
        fs.work.root = copy;
        fs.work.root_gen = fs.txn;
    }
    return c;
}

/* Copies the path from the root to the leaf for k. If lower is set, a key
   below a node's first separator lowers it, so that every separator stays
   <= the keys below it. */
static int descend_cow(struct key k, struct path *p, int lower)
{
    uint8_t *parent = NULL;
    uint32_t pidx = 0, h = fs.work.height;
    for (uint32_t d = 0; d < h; d++) {
        uint32_t level = h - 1 - d;
        uint8_t *n = cow(parent, pidx, level);
        if (!n)
            return -1;
        p->node[d] = n;
        p->idx[d] = 0;
        if (!level)
            break;
        uint32_t i = ptr_find(n, k);
        if (lower && i == 0 && kcmp(k, rdkey(ptr_at(n, 0))) < 0)
            wrkey(ptr_at(n, 0), k);
        p->idx[d] = i;
        parent = n;
        pidx = i;
    }
    return 0;
}

/* Inserts a child pointer at node depth d, position pos, splitting upwards. */
static int insert_ptr(struct path *p, int d, uint32_t pos, struct key k, uint64_t child)
{
    if (d < 0) { /* new root above the old one */
        if (fs.work.height >= MAX_HEIGHT)
            return fail("tree too deep");
        uint64_t rb;
        uint8_t *r = node_new(&rb, fs.work.height);
        if (!r)
            return -1;
        struct key lowest = { 0, 0 };
        wrkey(ptr_at(r, 0), lowest);
        wr64(ptr_at(r, 0) + 16, fs.work.root);
        wr64(ptr_at(r, 0) + 24, fs.work.root_gen);
        wrkey(ptr_at(r, 1), k);
        wr64(ptr_at(r, 1) + 16, child);
        wr64(ptr_at(r, 1) + 24, fs.txn);
        set_nitems(r, 2);
        fs.work.root = rb;
        fs.work.root_gen = fs.txn;
        fs.work.height++;
        return 0;
    }
    uint8_t *n = p->node[d];
    uint32_t count = nitems(n);
    if (count < MAX_PTRS) {
        move(ptr_at(n, pos + 1), ptr_at(n, pos), (size_t)(count - pos) * 32);
        wrkey(ptr_at(n, pos), k);
        wr64(ptr_at(n, pos) + 16, child);
        wr64(ptr_at(n, pos) + 24, fs.txn);
        set_nitems(n, count + 1);
        return 0;
    }
    uint64_t qb;
    uint8_t *q = node_new(&qb, n[25]);
    if (!q)
        return -1;
    uint32_t half = count / 2;
    memcpy(ptr_at(q, 0), ptr_at(n, half), (size_t)(count - half) * 32);
    set_nitems(q, count - half);
    set_nitems(n, half);
    uint8_t *into = pos <= half ? n : q;
    uint32_t at = pos <= half ? pos : pos - half;
    uint32_t c2 = nitems(into);
    move(ptr_at(into, at + 1), ptr_at(into, at), (size_t)(c2 - at) * 32);
    wrkey(ptr_at(into, at), k);
    wr64(ptr_at(into, at) + 16, child);
    wr64(ptr_at(into, at) + 24, fs.txn);
    set_nitems(into, c2 + 1);
    return insert_ptr(p, d - 1, d ? p->idx[d - 1] + 1 : 0, rdkey(ptr_at(q, 0)), qb);
}

static int split_leaf(struct path *p, int d)
{
    uint8_t *l = p->node[d];
    uint32_t count = nitems(l), end = leaf_end(l);
    if (count < 2)
        return fail("item too large");
    uint32_t pos = HDR, s = 0;
    while (s + 1 < count && pos - HDR < (end - HDR) / 2) {
        pos += 18 + rd16(l + pos + 16);
        s++;
    }
    if (!s) {
        pos += 18 + rd16(l + pos + 16);
        s = 1;
    }
    uint64_t rb;
    uint8_t *r = node_new(&rb, 0);
    if (!r)
        return -1;
    memcpy(r + HDR, l + pos, end - pos);
    set_nitems(r, count - s);
    set_nitems(l, s);
    memset(l + pos, 0, end - pos);
    return insert_ptr(p, d - 1, d ? p->idx[d - 1] + 1 : 0, rdkey(r + HDR), rb);
}

static int tree_insert(struct key k, const void *val, uint32_t len)
{
    if (len > MAX_VALUE)
        return fail("item too large");
    for (int attempt = 0; attempt < 4; attempt++) {
        struct path p;
        if (descend_cow(k, &p, 1))
            return -1;
        uint8_t *n = p.node[fs.work.height - 1];
        uint32_t idx;
        int found;
        uint32_t pos = leaf_find(n, k, &idx, &found);
        if (found)
            return fail("already exists");
        uint32_t end = leaf_end(n);
        if (end + 18 + len <= BS) {
            move(n + pos + 18 + len, n + pos, end - pos);
            wrkey(n + pos, k);
            wr16(n + pos + 16, len);
            memcpy(n + pos + 18, val, len);
            set_nitems(n, nitems(n) + 1);
            return 0;
        }
        if (split_leaf(&p, (int)fs.work.height - 1))
            return -1;
    }
    return fail("tree insert failed");
}

/* Removes pointer p->idx[d] from node d and frees its child; empty nodes go too. */
static int remove_ptr(struct path *p, int d)
{
    for (; d >= 0; d--) {
        uint8_t *n = p->node[d];
        uint32_t i = p->idx[d], count = nitems(n);
        if (free_node(rd64(ptr_at(n, i) + 16), rd64(ptr_at(n, i) + 24)))
            return -1;
        move(ptr_at(n, i), ptr_at(n, i + 1), (size_t)(count - i - 1) * 32);
        memset(ptr_at(n, count - 1), 0, 32);
        set_nitems(n, count - 1);
        if (count - 1 > 0)
            return 0;
        if (d == 0) { /* everything is gone: the root becomes an empty leaf */
            n[25] = 0;
            fs.work.height = 1;
            return 0;
        }
    }
    return 0;
}

/* Merges a small leaf with a neighbour when both fit into one block. */
static int try_merge(struct path *p, int d)
{
    uint8_t *parent = p->node[d - 1];
    uint32_t i = p->idx[d - 1], count = nitems(parent);
    if (count < 2)
        return 0;
    uint32_t a = i + 1 < count ? i : i - 1, b = a + 1;
    uint32_t other = a == i ? b : a;
    uint8_t *o = node_get(rd64(ptr_at(parent, other) + 16), rd64(ptr_at(parent, other) + 24), 0);
    if (!o)
        return -1;
    if (leaf_end(o) - HDR + leaf_end(p->node[d]) - HDR > BS - HDR)
        return 0;
    uint8_t *left = cow(parent, a, 0); /* the right one is only read, then freed */
    if (!left)
        return -1;
    uint8_t *right = node_get(rd64(ptr_at(parent, b) + 16), rd64(ptr_at(parent, b) + 24), 0);
    if (!right)
        return -1;
    uint32_t lend = leaf_end(left), rend = leaf_end(right);
    memcpy(left + lend, right + HDR, rend - HDR);
    set_nitems(left, nitems(left) + nitems(right));
    p->idx[d - 1] = b;
    return remove_ptr(p, d - 1);
}

/* Replaces root nodes that have a single child by that child. */
static int collapse_root(void)
{
    while (fs.work.height > 1) {
        uint8_t *r = node_get(fs.work.root, fs.work.root_gen, fs.work.height - 1);
        if (!r)
            return -1;
        if (nitems(r) != 1)
            return 0;
        uint64_t child = rd64(ptr_at(r, 0) + 16), cgen = rd64(ptr_at(r, 0) + 24);
        if (free_node(fs.work.root, fs.work.root_gen))
            return -1;
        fs.work.root = child;
        fs.work.root_gen = cgen;
        fs.work.height--;
    }
    return 0;
}

/* Returns 0 deleted, 1 not found, -1 error. */
static int tree_delete(struct key k)
{
    uint8_t val[MAX_VALUE];
    uint32_t len;
    int r = tree_get(k, val, &len);
    if (r != 1)
        return r < 0 ? -1 : 1;
    struct path p;
    if (descend_cow(k, &p, 0))
        return -1;
    int d = (int)fs.work.height - 1;
    uint8_t *n = p.node[d];
    uint32_t idx, end = leaf_end(n);
    int found;
    uint32_t pos = leaf_find(n, k, &idx, &found);
    if (!found)
        return fail("damaged DerpFS volume (tree changed)");
    uint32_t size = 18 + rd16(n + pos + 16);
    move(n + pos, n + pos + size, end - pos - size);
    memset(n + end - size, 0, size);
    set_nitems(n, nitems(n) - 1);
    if (d > 0) {
        if (!nitems(n)) {
            if (remove_ptr(&p, d - 1))
                return -1;
        } else if (leaf_end(n) - HDR < (BS - HDR) / 4 && try_merge(&p, d)) {
            return -1;
        }
    }
    return collapse_root();
}

/* ------------------------------------------------------------ transactions */

static void txn_abort(void)
{
    for (int i = 0; i < CACHE_SIZE; i++)
        if (fs.cache[i].dirty)
            fs.cache[i].valid = fs.cache[i].dirty = 0;
    if (fs.bits)
        memcpy(fs.bits, fs.area[fs.slot], (size_t)fs.nb * BMB_BYTES);
    fs.npending = 0;
    fs.work = fs.committed;
}

static void write_super(uint8_t *b, uint64_t gen, uint32_t slot)
{
    memset(b, 0, BS);
    memcpy(b + 32, fs_magic, 8);
    wr32(b + 40, 1);
    wr32(b + 44, BS);
    wr64(b + 48, fs.total);
    wr64(b + 56, AREA0);
    wr64(b + 64, AREA0 + (uint64_t)fs.nb);
    wr32(b + 72, fs.nb);
    wr32(b + 76, slot);
    wr64(b + 80, fs.work.root);
    wr64(b + 88, fs.work.root_gen);
    wr32(b + 96, fs.work.height);
    wr32(b + 100, fs.summary);
    wr64(b + 104, fs.work.next_oid);
    wr64(b + 112, fs.work.used);
    memcpy(b + 120, fs.uuid, 16);
    memcpy(b + 136, fs.label, 32);
    seal(b, 1 + slot, gen, T_SUPER);
}

/* Nodes, then the bitmap area of the other slot, then its superblock. */
static int commit(void)
{
    for (int i = 0; i < CACHE_SIZE; i++) {
        struct cache_entry *e = &fs.cache[i];
        if (!e->valid || !e->dirty)
            continue;
        seal(e->buf, e->block, fs.txn, T_NODE); /* keeps level and nitems */
        if (vol_io(1, e->block, 1, e->buf))
            goto failed;
        e->dirty = 0;
    }
    for (uint32_t i = 0; i < fs.npending; i++) {
        for (uint64_t b = 0; b < fs.pending[i].count; b++) {
            uint64_t block = fs.pending[i].start + b;
            if (bit_get(fs.bits, block)) {
                bit_put(fs.bits, block, 0);
                fs.work.used--;
            }
        }
    }
    fs.npending = 0;

    uint32_t s = fs.slot ^ 1;
    for (uint32_t i = 0; i < fs.nb; i++) {
        uint8_t *now = fs.bits + (size_t)i * BMB_BYTES, *disk = fs.area[s] + (size_t)i * BMB_BYTES;
        if (fs.area_valid[s] && same(now, disk, BMB_BYTES))
            continue;
        memset(scratch, 0, HDR);
        memcpy(scratch + HDR, now, BMB_BYTES);
        seal(scratch, AREA0 + (uint64_t)s * fs.nb + i, fs.txn, T_BITMAP);
        if (vol_io(1, AREA0 + (uint64_t)s * fs.nb + i, 1, scratch))
            goto failed;
        memcpy(disk, now, BMB_BYTES);
        fs.area_crc[s][i] = rd32(scratch + 4);
    }
    fs.summary = crc32c(fs.area_crc[s], (size_t)fs.nb * 4);
    write_super(scratch, fs.txn, s);
    if (vol_io(1, 1 + s, 1, scratch))
        goto failed;
    fs.area_valid[s] = 1;
    fs.slot = s;
    fs.gen = fs.txn;
    fs.committed = fs.work;
    return 0;
failed:
    /* The disk still holds the old state; this session cannot continue. */
    fs.failed = 1;
    return -1;
}

/* ------------------------------------------------------------ objects */

static uint64_t name_hash(const char *name, uint32_t len)
{
    uint64_t h = 0xCBF29CE484222325ull;
    for (uint32_t i = 0; i < len; i++)
        h = (h ^ (uint8_t)name[i]) * 0x100000001B3ull;
    return h & 0x00FFFFFFFFFFFFF8ull;
}

/* UTF-8, 1..255 bytes, no control characters, not "." or "..". */
static int valid_name(const char *s, uint32_t len)
{
    if (!len || len > 255 || (s[0] == '.' && (len == 1 || (len == 2 && s[1] == '.'))))
        return 0;
    for (uint32_t i = 0; i < len;) {
        uint8_t c = (uint8_t)s[i];
        uint32_t more;
        if (c < 0x20 || c == 0x7F || c == '/')
            return 0;
        if (c < 0x80)
            more = 0;
        else if (c >= 0xC2 && c <= 0xDF)
            more = 1;
        else if (c >= 0xE0 && c <= 0xEF)
            more = 2;
        else if (c >= 0xF0 && c <= 0xF4)
            more = 3;
        else
            return 0;
        for (uint32_t j = 1; j <= more; j++)
            if (i + j >= len || ((uint8_t)s[i + j] & 0xC0) != 0x80)
                return 0;
        i += more + 1;
    }
    return 1;
}

static int read_inode(uint64_t oid, uint32_t *kind, uint64_t *size)
{
    uint8_t val[MAX_VALUE];
    uint32_t len;
    int r = tree_get(mkkey(oid, I_INODE, 0), val, &len);
    if (r < 0)
        return -1;
    if (!r || len != INODE_SIZE)
        return fail("damaged DerpFS volume (missing inode)");
    *kind = rd16(val);
    *size = rd64(val + 8);
    if (*kind != KIND_FILE && *kind != KIND_DIR)
        return fail("damaged DerpFS volume (bad inode)");
    return 0;
}

static int put_inode(uint64_t oid, uint32_t kind, uint64_t size, uint64_t parent)
{
    uint8_t v[INODE_SIZE];
    memset(v, 0, sizeof(v));
    wr16(v, kind);
    wr32(v + 4, 1);
    wr64(v + 8, size);
    wr64(v + 16, parent);
    wr64(v + 40, fs.txn);
    if (tree_delete(mkkey(oid, I_INODE, 0)) < 0)
        return -1;
    return tree_insert(mkkey(oid, I_INODE, 0), v, INODE_SIZE);
}

/* Finds name in dir. Returns 1 found, 0 not, -1 error. *free_off gets a free
   dirent offset for the name (or ~0 if all probe slots are taken). */
static int dir_lookup(uint64_t dir, const char *name, uint32_t len, uint64_t *child,
                      uint32_t *kind, uint64_t *at, uint64_t *free_off)
{
    uint8_t val[MAX_VALUE];
    uint32_t vlen, taken = 0;
    uint64_t h = name_hash(name, len);
    struct key k = mkkey(dir, I_DIRENT, h), f;
    uint64_t first = k.x; /* probe slots are first .. first + 7 */
    for (int n = 0; n < 8; n++) {
        int r = tree_next(k, &f, val, &vlen);
        if (r < 0)
            return -1;
        if (!r || f.oid != dir || f.x >= first + 8)
            break;
        taken |= 1u << (f.x - first);
        if (vlen < 10 || vlen != 10u + val[9])
            return fail("damaged DerpFS volume (bad directory entry)");
        if (val[9] == len && same(val + 10, name, len)) {
            *child = rd64(val);
            *kind = val[8];
            *at = f.x;
            return 1;
        }
        k.x = f.x + 1;
    }
    if (free_off) {
        *free_off = ~0ull;
        for (uint32_t i = 0; i < 8; i++)
            if (!(taken & (1u << i))) {
                *free_off = h + i;
                break;
            }
    }
    return 0;
}

struct obj {
    uint64_t oid, size;
    uint32_t kind;
};

static int resolve(const char *path, struct obj *o)
{
    o->oid = ROOT_OID;
    if (read_inode(ROOT_OID, &o->kind, &o->size))
        return -1;
    if (o->kind != KIND_DIR)
        return fail("damaged DerpFS volume (root is not a directory)");
    for (int depth = 0; *path; depth++) {
        while (*path == '/')
            path++;
        uint32_t len = 0;
        while (path[len] && path[len] != '/')
            len++;
        if (!len)
            break;
        if (o->kind != KIND_DIR)
            return fail("not a directory");
        if (len > 255 || depth > 128)
            return fail("not found");
        uint64_t child, at;
        uint32_t kind;
        int r = dir_lookup(o->oid, path, len, &child, &kind, &at, NULL);
        if (r < 0)
            return -1;
        if (!r)
            return fail("not found");
        o->oid = child;
        if (read_inode(child, &o->kind, &o->size))
            return -1;
        if (o->kind != kind)
            return fail("damaged DerpFS volume (entry kind mismatch)");
        path += len;
    }
    return 0;
}

/* Resolves the parent directory of path; *leaf/*len name the last component. */
static int resolve_parent(const char *path, struct obj *dir, const char **leaf, uint32_t *len)
{
    char parent[256];
    uint32_t n = 0, cut = 0;
    for (; path[n]; n++)
        if (path[n] == '/')
            cut = n;
    if (n >= sizeof(parent) || !path[cut + 1])
        return fail("invalid path");
    memcpy(parent, path, cut);
    parent[cut] = 0;
    if (resolve(parent, dir))
        return -1;
    if (dir->kind != KIND_DIR)
        return fail("not a directory");
    *leaf = path + cut + 1;
    *len = n - cut - 1;
    if (!valid_name(*leaf, *len))
        return fail("invalid name (UTF-8, 1-255 bytes, no control characters)");
    return 0;
}

/* Deletes the inline data and extents of oid; extents are freed at commit. */
static int free_data(uint64_t oid)
{
    uint8_t val[MAX_VALUE];
    uint32_t len;
    struct key f;
    for (uint32_t guard = 0; guard < (1u << 24); guard++) {
        int r = tree_next(mkkey(oid, I_INLINE, 0), &f, val, &len);
        if (r < 0)
            return -1;
        if (!r || f.oid != oid)
            return 0;
        if (f.x >> 56 == I_EXTENT) {
            uint64_t n = len == 16 ? rd32(val + 8) : 0;
            if (!n || n > MAX_EXTENT || pend_free(rd64(val), n))
                return fail("damaged DerpFS volume (bad extent)");
        } else if (f.x >> 56 != I_INLINE) {
            return fail("damaged DerpFS volume (unknown item)");
        }
        if (tree_delete(f) < 0)
            return -1;
    }
    return fail("damaged DerpFS volume (too many extents)");
}

static int write_data(uint64_t oid, const uint8_t *data, uint32_t size)
{
    if (!size)
        return 0;
    if (size <= INLINE_MAX)
        return tree_insert(mkkey(oid, I_INLINE, 0), data, size);
    for (uint64_t off = 0; off < size;) {
        uint64_t start, got, want = (size - off + BS - 1) / BS;
        if (want > MAX_EXTENT)
            want = MAX_EXTENT;
        if (alloc_blocks(want, &start, &got))
            return -1;
        uint64_t bytes = got * BS < size - off ? got * BS : size - off;
        uint64_t full = bytes / BS;
        uint32_t crc = ~0u;
        if (full) {
            if (vol_io(1, start, full, (void *)(data + off)))
                return -1;
            crc = crc_update(crc, data + off, full * BS);
        }
        if (bytes % BS) {
            memset(scratch, 0, BS);
            memcpy(scratch, data + off + full * BS, bytes % BS);
            if (vol_io(1, start + full, 1, scratch))
                return -1;
            crc = crc_update(crc, scratch, BS);
        }
        uint8_t v[16];
        wr64(v, start);
        wr32(v + 8, (uint32_t)got);
        wr32(v + 12, ~crc);
        if (tree_insert(mkkey(oid, I_EXTENT, off), v, 16))
            return -1;
        off += got * BS;
    }
    return 0;
}

/* ------------------------------------------------------------ mount */

static void derp_unmount(void)
{
    if (fs.cache_mem)
        page_free(fs.cache_mem, CACHE_SIZE);
    if (fs.bits)
        page_free(fs.bits, fs.bitmap_pages);
    for (int s = 0; s < 2; s++) {
        if (fs.area[s])
            page_free(fs.area[s], fs.bitmap_pages);
        kfree(fs.area_crc[s]);
    }
    kfree(fs.pending);
    memset(&fs, 0, sizeof(fs));
}

/* Checks a superblock against the volume. */
static int super_valid(uint8_t *b, uint32_t slot, uint64_t max_blocks)
{
    if (!block_ok(b, 1 + slot, T_SUPER) || !same(b + 32, fs_magic, 8) || rd32(b + 40) != 1 ||
        rd32(b + 44) != BS || rd32(b + 76) != slot)
        return 0;
    uint64_t total = rd64(b + 48);
    uint32_t nb = rd32(b + 72), height = rd32(b + 96);
    if (total > max_blocks || total > MAX_BLOCKS || nb != (total + BMB_BITS - 1) / BMB_BITS)
        return 0;
    uint64_t fixed = AREA0 + 2ull * nb;
    return total > fixed && rd64(b + 56) == AREA0 && rd64(b + 64) == AREA0 + (uint64_t)nb &&
           height >= 1 && height <= MAX_HEIGHT && rd64(b + 80) >= fixed && rd64(b + 80) < total &&
           rd64(b + 88) <= rd64(b + 16) && rd64(b + 104) > ROOT_OID && rd64(b + 112) <= total;
}

/* Loads bitmap area s into memory. Returns 0 if all blocks and the summary check out. */
static int load_area(uint32_t s, uint32_t summary)
{
    for (uint32_t i = 0; i < fs.nb; i++) {
        uint64_t block = AREA0 + (uint64_t)s * fs.nb + i;
        if (vol_io(0, block, 1, scratch) || !block_ok(scratch, block, T_BITMAP))
            return -1;
        memcpy(fs.area[s] + (size_t)i * BMB_BYTES, scratch + HDR, BMB_BYTES);
        fs.area_crc[s][i] = rd32(scratch + 4);
    }
    return crc32c(fs.area_crc[s], (size_t)fs.nb * 4) == summary ? 0 : -1;
}

static const char *derp_mount(struct volume *v, int writable)
{
    derp_unmount();
    crc_init();
    error = NULL;
    if (v->sectors < 64 * SPB)
        return "not recognized";
    fs.vol = v;
    fs.total = (v->sectors - 1) / SPB;
    int magic = 0, best = -1;
    for (uint32_t s = 0; s < 2; s++) {
        if (vol_io(0, 1 + s, 1, super_buf[s])) {
            derp_unmount();
            return "I/O error";
        }
        if (rd32(super_buf[s]) == MAGIC && super_buf[s][24] == T_SUPER)
            magic = 1;
        if (super_valid(super_buf[s], s, fs.total) &&
            (best < 0 || rd64(super_buf[s] + 16) > rd64(super_buf[best] + 16)))
            best = (int)s;
    }
    if (best < 0) {
        derp_unmount();
        return magic ? "damaged DerpFS volume (no valid superblock)" : "not recognized";
    }
    const uint8_t *sb = super_buf[best];
    fs.slot = (uint32_t)best;
    fs.gen = rd64(sb + 16);
    fs.total = rd64(sb + 48);
    fs.nb = rd32(sb + 72);
    fs.fixed = AREA0 + 2ull * fs.nb;
    fs.summary = rd32(sb + 100);
    fs.work.root = rd64(sb + 80);
    fs.work.root_gen = rd64(sb + 88);
    fs.work.height = rd32(sb + 96);
    fs.work.next_oid = rd64(sb + 104);
    fs.work.used = rd64(sb + 112);
    memcpy(fs.uuid, sb + 120, 16);
    memcpy(fs.label, sb + 136, 32);
    fs.committed = fs.work;
    fs.cursor = fs.fixed;

    const char *err = "out of memory";
    if (!(fs.cache_mem = page_alloc(CACHE_SIZE)))
        goto out;
    for (int i = 0; i < CACHE_SIZE; i++)
        fs.cache[i].buf = fs.cache_mem + (size_t)i * BS;
    uint32_t kind;
    uint64_t size;
    if (read_inode(ROOT_OID, &kind, &size) || kind != KIND_DIR) {
        err = error ? error : "damaged DerpFS volume (root directory)";
        goto out;
    }
    if (writable) {
        size_t bytes = (size_t)fs.nb * BMB_BYTES;
        fs.bitmap_pages = (bytes + PAGE_SIZE - 1) / PAGE_SIZE;
        fs.bits = page_alloc(fs.bitmap_pages);
        fs.area[0] = page_alloc(fs.bitmap_pages);
        fs.area[1] = page_alloc(fs.bitmap_pages);
        fs.area_crc[0] = kmalloc((size_t)fs.nb * 4);
        fs.area_crc[1] = kmalloc((size_t)fs.nb * 4);
        if (!fs.bits || !fs.area[0] || !fs.area[1] || !fs.area_crc[0] || !fs.area_crc[1])
            goto out;
        if (load_area(fs.slot, fs.summary)) {
            err = "damaged DerpFS volume (free space bitmap): mount read-only";
            goto out;
        }
        fs.area_valid[fs.slot] = 1;
        uint32_t o = fs.slot ^ 1;
        error = NULL;
        if (super_valid(super_buf[o], o, fs.total) && rd64(super_buf[o] + 16) < fs.gen &&
            rd64(super_buf[o] + 48) == fs.total && !load_area(o, rd32(super_buf[o] + 100))) {
            fs.area_valid[o] = 1;
        } else { /* superseded or never written: rewrite it completely */
            memset(fs.area[o], 0, bytes);
        }
        error = NULL;
        memcpy(fs.bits, fs.area[fs.slot], bytes);
        for (uint64_t b = 0; b < fs.fixed; b++)
            if (!bit_get(fs.bits, b)) {
                err = "damaged DerpFS volume (bitmap): mount read-only";
                goto out;
            }
        fs.writable = 1;
    }
    return NULL;
out:
    derp_unmount();
    return err;
}

/* ------------------------------------------------------------ operations */

static const char *derp_check_dir(const char *path)
{
    struct obj o;
    if (!fs.vol)
        return "nothing mounted";
    error = NULL;
    if (resolve(path, &o))
        return error;
    return o.kind == KIND_DIR ? NULL : "not a directory";
}

static const char *derp_list(const char *path)
{
    struct obj o;
    uint8_t val[MAX_VALUE];
    char name[256];
    uint32_t len;
    struct key k, f;
    const char *err = derp_check_dir(path);
    if (err)
        return err;
    resolve(path, &o);
    k = mkkey(o.oid, I_DIRENT, 0);
    for (uint32_t guard = 0; guard < (1u << 24); guard++) {
        int r = tree_next(k, &f, val, &len);
        if (r < 0)
            return error;
        if (!r || f.oid != o.oid || f.x >> 56 != I_DIRENT)
            return NULL;
        if (len < 10 || len != 10u + val[9])
            return "damaged DerpFS volume (bad directory entry)";
        memcpy(name, val + 10, val[9]);
        name[val[9]] = 0;
        uint32_t kind;
        uint64_t size;
        if (read_inode(rd64(val), &kind, &size))
            return error;
        if (kind == KIND_DIR)
            kprintf("     <DIR>  %s\n", name);
        else
            kprintf("%u  %s\n", size, name);
        k.x = f.x + 1;
    }
    return "damaged DerpFS volume (directory loop)";
}

static const char *derp_read_file(const char *path, uint8_t **data, uint32_t *size)
{
    struct obj o;
    uint8_t val[MAX_VALUE];
    uint32_t len;
    struct key f;
    if (!fs.vol)
        return "nothing mounted";
    error = NULL;
    if (resolve(path, &o))
        return error;
    if (o.kind != KIND_FILE)
        return "is a directory";
    if (o.size > MAX_FILE)
        return "file too large (limit 32 MiB)";
    uint64_t alloc = (o.size + BS - 1) / BS * BS;
    uint8_t *buf = kmalloc((size_t)alloc + 1);
    if (!buf)
        return "out of memory";
    memset(buf, 0, (size_t)alloc + 1);
    uint64_t done = 0;
    struct key k = mkkey(o.oid, I_INLINE, 0);
    for (uint32_t guard = 0; guard < (1u << 20); guard++) {
        int r = tree_next(k, &f, val, &len);
        if (r < 0)
            goto fail;
        if (!r || f.oid != o.oid)
            break;
        uint64_t type = f.x >> 56, off = f.x & OFF_MASK;
        if (type == I_INLINE) {
            if (off || len != o.size)
                goto damaged;
            memcpy(buf, val, len);
        } else if (type == I_EXTENT) {
            uint64_t start = rd64(val), n = rd32(val + 8);
            if (len != 16 || off % BS || off < done || !n || n > MAX_EXTENT || off + n * BS > alloc ||
                start < fs.fixed || start >= fs.total || n > fs.total - start)
                goto damaged;
            if (vol_io(0, start, n, buf + off))
                goto fail;
            if (crc32c(buf + off, n * BS) != rd32(val + 12)) {
                error = "data checksum mismatch";
                goto fail;
            }
            done = off + n * BS;
        } else {
            goto damaged;
        }
        k.x = f.x + 1;
    }
    memset(buf + o.size, 0, (size_t)(alloc - o.size));
    *data = buf;
    *size = (uint32_t)o.size;
    return NULL;
damaged:
    error = "damaged DerpFS volume (bad file data)";
fail:
    kfree(buf);
    return error ? error : "I/O error";
}

struct op {
    const char *path;
    const void *data;
    uint32_t size;
};

static int do_write_file(const struct op *op)
{
    struct obj dir;
    const char *leaf;
    uint32_t len = 0, kind = 0;
    uint64_t oid = 0, at = 0, free_off = 0;
    if (resolve_parent(op->path, &dir, &leaf, &len))
        return -1;
    int r = dir_lookup(dir.oid, leaf, len, &oid, &kind, &at, &free_off);
    if (r < 0)
        return -1;
    if (r) { /* overwrite: the old data is released at commit */
        if (kind == KIND_DIR)
            return fail("is a directory");
        if (free_data(oid))
            return -1;
    } else {
        uint8_t v[10 + 255];
        if (free_off == ~0ull)
            return fail("too many names with the same hash");
        oid = fs.work.next_oid++;
        wr64(v, oid);
        v[8] = KIND_FILE;
        v[9] = (uint8_t)len;
        memcpy(v + 10, leaf, len);
        if (tree_insert(mkkey(dir.oid, I_DIRENT, free_off), v, 10 + len))
            return -1;
    }
    if (write_data(oid, op->data, op->size))
        return -1;
    return put_inode(oid, KIND_FILE, op->size, dir.oid);
}

static int do_mkdir(const struct op *op)
{
    struct obj dir;
    const char *leaf;
    uint32_t len = 0, kind = 0;
    uint64_t oid = 0, at = 0, free_off = 0;
    uint8_t v[10 + 255];
    if (resolve_parent(op->path, &dir, &leaf, &len))
        return -1;
    int r = dir_lookup(dir.oid, leaf, len, &oid, &kind, &at, &free_off);
    if (r)
        return r < 0 ? -1 : fail("already exists");
    if (free_off == ~0ull)
        return fail("too many names with the same hash");
    oid = fs.work.next_oid++;
    wr64(v, oid);
    v[8] = KIND_DIR;
    v[9] = (uint8_t)len;
    memcpy(v + 10, leaf, len);
    if (tree_insert(mkkey(dir.oid, I_DIRENT, free_off), v, 10 + len))
        return -1;
    return put_inode(oid, KIND_DIR, 0, dir.oid);
}

static int do_remove(const struct op *op)
{
    struct obj dir;
    const char *leaf;
    uint32_t len = 0, kind = 0;
    uint64_t oid = 0, at = 0;
    if (op->path[0] == '/' && !op->path[1])
        return fail("cannot remove the root directory");
    if (resolve_parent(op->path, &dir, &leaf, &len))
        return -1;
    int r = dir_lookup(dir.oid, leaf, len, &oid, &kind, &at, NULL);
    if (r <= 0)
        return r < 0 ? -1 : fail("not found");
    if (kind == KIND_DIR) {
        uint8_t val[MAX_VALUE];
        uint32_t vlen;
        struct key f;
        r = tree_next(mkkey(oid, I_DIRENT, 0), &f, val, &vlen);
        if (r < 0)
            return -1;
        if (r && f.oid == oid && f.x >> 56 == I_DIRENT)
            return fail("directory not empty");
    }
    struct key k = { dir.oid, at };
    if (tree_delete(k) || free_data(oid) || tree_delete(mkkey(oid, I_INODE, 0)))
        return fail("damaged DerpFS volume (missing item)");
    return 0;
}

/* Runs one operation as one transaction. */
static const char *run(int (*body)(const struct op *), const struct op *op)
{
    if (!fs.vol)
        return "nothing mounted";
    if (!fs.writable)
        return "read-only (use: mount <volume> -w)";
    if (fs.failed)
        return "an earlier write failed: remount the volume";
    for (int attempt = 0;; attempt++) {
        error = NULL;
        fs.txn = fs.gen + 1;
        if (!body(op) && !commit())
            return NULL;
        if (fs.failed)
            break;
        txn_abort();
        if (attempt || error != disk_full)
            break;
        /* Blocks freed by the previous operation are still held by the
           older superblock. Committing the current state once more into
           that slot releases them; then try again. */
        error = NULL;
        fs.txn = fs.gen + 1;
        if (commit())
            break;
    }
    return error ? error : "I/O error";
}

static const char *derp_write_file(const char *path, const void *data, uint32_t size)
{
    struct op op = { path, data, size };
    return run(do_write_file, &op);
}

static const char *derp_mkdir(const char *path)
{
    struct op op = { path, NULL, 0 };
    return run(do_mkdir, &op);
}

static const char *derp_remove(const char *path)
{
    struct op op = { path, NULL, 0 };
    return run(do_remove, &op);
}

/* ------------------------------------------------------------ mkfs */

static int format_write(struct volume *v, uint64_t block, const void *buf)
{
    return v->disk->write(v->disk, v->start + block * SPB, SPB, buf);
}

const char *derpfs_format(struct volume *v)
{
    derp_unmount();
    crc_init();
    uint64_t total = (v->sectors - 1) / SPB;
    if (v->sectors < 1 || total > MAX_BLOCKS)
        return "volume too large";
    uint32_t nb = (uint32_t)((total + BMB_BITS - 1) / BMB_BITS);
    uint64_t fixed = AREA0 + 2ull * nb, root = fixed;
    if (total < fixed + 64)
        return "volume too small";

    /* Wipe old signatures: the first 64 KiB and the last sector. */
    memset(scratch, 0, BS);
    for (uint64_t b = 0; b < AREA0; b++)
        if (format_write(v, b, scratch))
            return "I/O error";
    if (v->disk->write(v->disk, v->start + v->sectors - 1, 1, scratch))
        return "I/O error";

    /* Root leaf with the root directory's inode. */
    uint8_t *n = scratch;
    memset(n, 0, BS);
    n[25] = 0;
    set_nitems(n, 1);
    wrkey(n + HDR, mkkey(ROOT_OID, I_INODE, 0));
    wr16(n + HDR + 16, INODE_SIZE);
    wr16(n + HDR + 18, KIND_DIR);
    wr32(n + HDR + 18 + 4, 1);
    wr64(n + HDR + 18 + 16, ROOT_OID);
    wr64(n + HDR + 18 + 40, 1);
    seal(n, root, 1, T_NODE);
    if (format_write(v, root, n))
        return "I/O error";

    /* Bitmap area 0: the fixed blocks and the root leaf are in use. */
    uint32_t summary = ~0u;
    for (uint32_t i = 0; i < nb; i++) {
        memset(scratch, 0, BS);
        for (uint64_t b = (uint64_t)i * BMB_BITS; b <= root && b < (uint64_t)(i + 1) * BMB_BITS; b++)
            bit_put(scratch + HDR, b - (uint64_t)i * BMB_BITS, 1);
        seal(scratch, AREA0 + i, 1, T_BITMAP);
        if (format_write(v, AREA0 + i, scratch))
            return "I/O error";
        summary = crc_update(summary, scratch + 4, 4);
    }

    /* Superblock slot 0, generation 1. Slot 1 stays zero. */
    uint8_t *b = scratch;
    memset(b, 0, BS);
    memcpy(b + 32, fs_magic, 8);
    wr32(b + 40, 1);
    wr32(b + 44, BS);
    wr64(b + 48, total);
    wr64(b + 56, AREA0);
    wr64(b + 64, AREA0 + (uint64_t)nb);
    wr32(b + 72, nb);
    wr32(b + 76, 0);
    wr64(b + 80, root);
    wr64(b + 88, 1);
    wr32(b + 96, 1);
    wr32(b + 100, ~summary);
    wr64(b + 104, ROOT_OID + 1);
    wr64(b + 112, root + 1);
    uint64_t seed = __rdtsc() ^ (timer_ticks() << 32) ^ v->start;
    for (int i = 0; i < 16; i++) {
        seed = seed * 6364136223846793005ull + 1442695040888963407ull;
        b[120 + i] = (uint8_t)(seed >> 56);
    }
    b[120 + 6] = (uint8_t)((b[120 + 6] & 0x0F) | 0x40);
    b[120 + 8] = (uint8_t)((b[120 + 8] & 0x3F) | 0x80);
    memcpy(b + 136, "DerpOS", 6);
    seal(b, 1, 1, T_SUPER);
    if (format_write(v, 1, b))
        return "I/O error";
    return NULL;
}

const struct filesystem derpfs_fs = {
    "DerpFS", derp_mount, derp_unmount, derp_list, derp_check_dir,
    derp_read_file, derp_write_file, derp_mkdir, derp_remove,
};
