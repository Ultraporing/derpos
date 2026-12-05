/* NTFS, read-only. Layouts follow the Linux-NTFS project documentation
   (flatcap.github.io/linux-ntfs): boot sector, MFT file records with update
   sequence fixups, attributes and runlists, $ATTRIBUTE_LIST, and $I30 B+tree
   indexes (INDEX_ROOT + INDX blocks). Nothing is ever written to the volume.
   Every on-disk value is treated as untrusted. */
#include "storage.h"

#define AT_STANDARD_INFO  0x10
#define AT_ATTRIBUTE_LIST 0x20
#define AT_FILE_NAME      0x30
#define AT_VOLUME_INFO    0x70
#define AT_DATA           0x80
#define AT_INDEX_ROOT     0x90
#define AT_INDEX_ALLOC    0xA0
#define AT_REPARSE        0xC0
#define AT_END            0xFFFFFFFFu

#define REC_IN_USE      0x0001
#define REC_IS_DIR      0x0002
#define ATTR_COMPRESSED 0x00FF
#define ATTR_ENCRYPTED  0x4000
#define ATTR_SPARSE     0x8000

/* $STANDARD_INFORMATION file attributes */
#define FA_OFFLINE          0x00001000
#define FA_ENCRYPTED        0x00004000
#define FA_RECALL_ON_OPEN   0x00040000
#define FA_RECALL_ON_ACCESS 0x00400000

#define TAG_MOUNT_POINT 0xA0000003u
#define TAG_SYMLINK     0xA000000Cu
#define TAG_DEDUP       0x80000013u
#define TAG_WOF         0x80000017u

#define REC_MFT    0
#define REC_VOLUME 3
#define REC_ROOT   5
#define REF_MASK   0x0000FFFFFFFFFFFFull

#define SPARSE        (~0ull)
#define MAX_RUNS      (1u << 20)
#define MAX_ATTR_LIST (4u << 20)
#define MAX_DEPTH     16

static const char *const DAMAGED = "damaged NTFS structure";
static const char *const NO_MEM = "out of memory";
static const char *const COMPRESSED = "compressed/encrypted NTFS files are not supported";

struct run {
    uint64_t vcn, len, lcn; /* lcn == SPARSE for holes */
};
struct runlist {
    struct run *r;
    uint32_t n, cap;
};

/* One attribute, all its pieces merged (see find_attr). */
struct attr {
    int found, resident;
    uint8_t *value;     /* resident: kmalloc'ed copy */
    struct runlist rl;  /* non-resident: runs in VCN order */
    uint64_t size, init, end_vcn;
    uint16_t flags, cunit;
};

static struct {
    struct volume *vol;
    uint64_t bytes;       /* bytes of the volume we may read */
    uint64_t clusters, mft_records;
    uint32_t bps, cluster_size, cluster_shift, rec_size, idx_size;
    struct runlist mft;   /* $MFT's own $DATA */
    uint8_t *sector;      /* scratch for unaligned reads */
} fs;

static uint16_t rd16(const uint8_t *p) { return *(const uint16_t *)p; }
static uint32_t rd32(const uint8_t *p) { return *(const uint32_t *)p; }
static uint64_t rd64(const uint8_t *p) { return *(const uint64_t *)p; }

static int same(const uint8_t *a, const char *b, size_t n)
{
    for (size_t i = 0; i < n; i++)
        if (a[i] != (uint8_t)b[i])
            return 0;
    return 1;
}

static uint32_t log2u(uint64_t n)
{
    uint32_t s = 0;
    while (n > 1) {
        n >>= 1;
        s++;
    }
    return s;
}

/* Byte-addressed volume read, in 512-byte disk sectors. */
static int read_bytes(uint64_t off, uint64_t len, uint8_t *dst)
{
    struct volume *v = fs.vol;
    if (off > fs.bytes || len > fs.bytes - off)
        return -1;
    while (len) {
        uint64_t lba = off / SECTOR_SIZE, in = off % SECTOR_SIZE, n;
        if (in || len < SECTOR_SIZE) {
            n = SECTOR_SIZE - in < len ? SECTOR_SIZE - in : len;
            if (v->disk->read(v->disk, v->start + lba, 1, fs.sector))
                return -1;
            memcpy(dst, fs.sector + in, (size_t)n);
        } else {
            uint64_t count = len / SECTOR_SIZE;
            if (count > 256)
                count = 256;
            if (v->disk->read(v->disk, v->start + lba, (uint32_t)count, dst))
                return -1;
            n = count * SECTOR_SIZE;
        }
        dst += n;
        off += n;
        len -= n;
    }
    return 0;
}

static int push_run(struct runlist *rl, uint64_t vcn, uint64_t len, uint64_t lcn)
{
    if (rl->n == rl->cap) {
        uint32_t cap = rl->cap ? rl->cap * 2 : 16;
        if (cap > MAX_RUNS)
            return -1;
        struct run *r = kmalloc(cap * sizeof(*r));
        if (!r)
            return -1;
        if (rl->n)
            memcpy(r, rl->r, rl->n * sizeof(*r));
        kfree(rl->r);
        rl->r = r;
        rl->cap = cap;
    }
    rl->r[rl->n].vcn = vcn;
    rl->r[rl->n].len = len;
    rl->r[rl->n].lcn = lcn;
    rl->n++;
    return 0;
}

/* Decodes a mapping-pairs array starting at vcn; *end gets the next VCN. */
static int decode_runs(const uint8_t *p, uint32_t len, uint64_t vcn, struct runlist *rl, uint64_t *end)
{
    uint64_t lcn = 0, max_vcn = (1ull << 62) >> fs.cluster_shift;
    uint32_t pos = 0;
    if (vcn > max_vcn)
        return -1;
    while (pos < len && p[pos]) {
        uint32_t ls = p[pos] & 15, os = p[pos] >> 4;
        uint64_t n = 0, d = 0, run_lcn = SPARSE;
        if (!ls || ls > 8 || os > 8 || 1 + ls + os > len - pos)
            return -1;
        for (uint32_t i = 0; i < ls; i++)
            n |= (uint64_t)p[pos + 1 + i] << (8 * i);
        for (uint32_t i = 0; i < os; i++)
            d |= (uint64_t)p[pos + 1 + ls + i] << (8 * i);
        if (os && os < 8 && ((d >> (8 * os - 1)) & 1))
            d |= ~0ull << (8 * os); /* sign-extend the LCN delta */
        pos += 1 + ls + os;
        if (!n || n > max_vcn - vcn)
            return -1;
        if (os) { /* no offset = sparse run, previous LCN stays */
            lcn += d;
            if (lcn >= fs.clusters || n > fs.clusters - lcn)
                return -1;
            run_lcn = lcn;
        }
        if (push_run(rl, vcn, n, run_lcn))
            return -1;
        vcn += n;
    }
    *end = vcn;
    return 0;
}

/* Reads [off, off+len) of a run-mapped stream. Holes read as zeros. */
static int read_runs(const struct runlist *rl, uint64_t off, uint64_t len, uint8_t *dst)
{
    uint32_t i = 0;
    while (len) {
        uint64_t vcn = off >> fs.cluster_shift;
        while (i < rl->n && rl->r[i].vcn + rl->r[i].len <= vcn)
            i++;
        if (i == rl->n || rl->r[i].vcn > vcn)
            return -1;
        const struct run *r = &rl->r[i];
        uint64_t in = off - (r->vcn << fs.cluster_shift);
        uint64_t n = (r->len << fs.cluster_shift) - in;
        if (n > len)
            n = len;
        if (r->lcn == SPARSE)
            memset(dst, 0, (size_t)n);
        else if (read_bytes((r->lcn << fs.cluster_shift) + in, n, dst))
            return -1;
        dst += n;
        off += n;
        len -= n;
    }
    return 0;
}

/* Checks the magic and applies the update sequence array (512-byte stride). */
static int fixup(uint8_t *b, uint32_t size, const char *magic)
{
    uint32_t ofs = rd16(b + 4), count = rd16(b + 6);
    if (!same(b, magic, 4) || count != size / 512 + 1 || (ofs & 1) || ofs < 8 || ofs + 2 * count > 510)
        return -1;
    uint16_t usn = rd16(b + ofs);
    for (uint32_t i = 1; i < count; i++) {
        uint8_t *p = b + i * 512 - 2;
        if (rd16(p) != usn)
            return -1; /* torn write or not a record */
        memcpy(p, b + ofs + 2 * i, 2);
    }
    return 0;
}

static const char *read_record(uint64_t no, uint8_t *buf)
{
    if (no >= fs.mft_records)
        return "bad MFT record number";
    if (read_runs(&fs.mft, no * fs.rec_size, fs.rec_size, buf))
        return "I/O error";
    if (fixup(buf, fs.rec_size, "FILE"))
        return "damaged MFT record";
    uint32_t first = rd16(buf + 0x14), used = rd32(buf + 0x18);
    if (!(rd16(buf + 0x16) & REC_IN_USE))
        return "deleted MFT record";
    if (first < 0x18 || (first & 7) || used > fs.rec_size || first + 8 > used ||
        (rd16(buf + 4) >= 0x30 && rd32(buf + 0x2C) != (uint32_t)no))
        return "damaged MFT record";
    return NULL;
}

/* Returns the attribute at *pos and advances, or NULL at the end / on damage. */
static const uint8_t *next_attr(const uint8_t *rec, uint32_t *pos)
{
    uint32_t used = rd32(rec + 0x18);
    if (*pos + 8 > used)
        return NULL;
    const uint8_t *a = rec + *pos;
    uint32_t len = rd32(a + 4);
    if (rd32(a) == AT_END || len < 0x18 || (len & 7) || len > used - *pos)
        return NULL;
    if (a[8]) {
        if (len < 0x40 || rd16(a + 0x20) < 0x40 || rd16(a + 0x20) > len)
            return NULL;
    } else if (rd16(a + 0x14) > len || rd32(a + 0x10) > len - rd16(a + 0x14)) {
        return NULL;
    }
    if (rd16(a + 0x0A) + 2u * a[9] > len)
        return NULL;
    *pos += len;
    return a;
}

static int utf16_is(const uint8_t *u, uint32_t chars, const char *s)
{
    uint32_t i = 0;
    for (; i < chars && s[i]; i++)
        if (rd16(u + 2 * i) != (uint8_t)s[i])
            return 0;
    return i == chars && !s[i];
}

static const uint8_t *find_in_record(const uint8_t *rec, uint32_t type, const char *name, int by_id,
                                     uint16_t id)
{
    uint32_t pos = rd16(rec + 0x14);
    const uint8_t *a;
    while ((a = next_attr(rec, &pos)) != NULL)
        if (rd32(a) == type && utf16_is(a + rd16(a + 0x0A), a[9], name) &&
            (!by_id || rd16(a + 0x0E) == id))
            return a;
    return NULL;
}

static void attr_free(struct attr *a)
{
    kfree(a->value);
    kfree(a->rl.r);
    memset(a, 0, sizeof(*a));
}

/* Adds one piece of an attribute. Sizes and flags come from the first piece. */
static const char *add_piece(const uint8_t *a, struct attr *out, int first)
{
    if (!a[8]) {
        uint32_t vlen = rd32(a + 0x10);
        if (!first)
            return DAMAGED;
        out->value = kmalloc((size_t)vlen + 1);
        if (!out->value)
            return NO_MEM;
        memcpy(out->value, a + rd16(a + 0x14), vlen);
        out->resident = 1;
        out->size = out->init = vlen;
        out->flags = rd16(a + 0x0C);
        return NULL;
    }
    uint64_t low = rd64(a + 0x10), high = rd64(a + 0x18), end;
    if (out->resident)
        return DAMAGED;
    if (first) {
        if (low)
            return DAMAGED;
        out->flags = rd16(a + 0x0C);
        out->cunit = rd16(a + 0x22);
        out->size = rd64(a + 0x30);
        out->init = rd64(a + 0x38);
        if (out->init > out->size)
            out->init = out->size;
    } else if (low != out->end_vcn) {
        return DAMAGED; /* pieces must be contiguous */
    }
    uint32_t roff = rd16(a + 0x20);
    if (decode_runs(a + roff, rd32(a + 4) - roff, low, &out->rl, &end) ||
        (end != high + 1 && !(end == low && high <= low)))
        return "damaged NTFS runlist";
    out->end_vcn = end;
    return NULL;
}

/* Reads [off, off+len) of an attribute's value; past the initialized size reads zeros. */
static int attr_read(const struct attr *a, uint64_t off, uint64_t len, uint8_t *dst)
{
    if (off > a->size || len > a->size - off)
        return -1;
    if (a->resident) {
        memcpy(dst, a->value + off, (size_t)len);
        return 0;
    }
    if (off + len > a->init) {
        uint64_t keep = a->init > off ? a->init - off : 0;
        memset(dst + keep, 0, (size_t)(len - keep));
        len = keep;
    }
    return read_runs(&a->rl, off, len, dst);
}

/* Finds attribute (type, name) of base record no, following $ATTRIBUTE_LIST.
   Returns NULL with out->found == 0 if there is none. */
static const char *find_attr(uint64_t no, uint32_t type, const char *name, struct attr *out)
{
    struct attr list;
    uint8_t *rec = kmalloc(fs.rec_size), *ext = kmalloc(fs.rec_size), *lv = NULL;
    const uint8_t *a;
    const char *err = NULL;

    memset(out, 0, sizeof(*out));
    memset(&list, 0, sizeof(list));
    if (!rec || !ext) {
        err = NO_MEM;
        goto done;
    }
    if ((err = read_record(no, rec)) != NULL)
        goto done;
    a = find_in_record(rec, AT_ATTRIBUTE_LIST, "", 0, 0);
    if (!a || type == AT_ATTRIBUTE_LIST) {
        a = find_in_record(rec, type, name, 0, 0);
        if (a) {
            out->found = 1;
            err = add_piece(a, out, 1);
        }
        goto done;
    }

    /* The attribute list is always in the base record. */
    if ((err = add_piece(a, &list, 1)) != NULL)
        goto done;
    if (list.size > MAX_ATTR_LIST || (!list.resident && (list.flags & (ATTR_COMPRESSED | ATTR_ENCRYPTED)))) {
        err = DAMAGED;
        goto done;
    }
    lv = kmalloc((size_t)list.size + 1);
    if (!lv) {
        err = NO_MEM;
        goto done;
    }
    if (attr_read(&list, 0, list.size, lv)) {
        err = "I/O error";
        goto done;
    }
    for (uint32_t pos = 0, elen; pos + 0x1A <= list.size; pos += elen) {
        const uint8_t *e = lv + pos;
        elen = rd16(e + 4);
        if (elen < 0x1A || elen > list.size - pos || e[7] + 2u * e[6] > elen) {
            err = DAMAGED;
            break;
        }
        if (rd32(e) != type || !utf16_is(e + e[7], e[6], name))
            continue;
        uint64_t piece = rd64(e + 0x10) & REF_MASK;
        const uint8_t *src = rec;
        if (piece != no) {
            if ((err = read_record(piece, ext)) != NULL)
                break;
            if ((rd64(ext + 0x20) & REF_MASK) != no) {
                err = DAMAGED; /* extension record of another file */
                break;
            }
            src = ext;
        }
        a = find_in_record(src, type, name, 1, rd16(e + 0x18));
        if (!a) {
            err = DAMAGED;
            break;
        }
        if ((err = add_piece(a, out, !out->found)) != NULL)
            break;
        out->found = 1;
        if (out->resident)
            break;
    }
done:
    kfree(lv);
    attr_free(&list);
    kfree(rec);
    kfree(ext);
    if (err)
        attr_free(out);
    return err;
}

/* Reads the record a directory entry points to; checks it is still that file. */
static const char *entry_record(uint64_t ref, uint8_t *rec)
{
    const char *err = read_record(ref & REF_MASK, rec);
    if (!err && (ref >> 48) && rd16(rec + 0x10) != (uint16_t)(ref >> 48))
        err = "stale directory entry";
    if (!err && (rd64(rec + 0x20) & REF_MASK))
        err = "damaged MFT record";
    return err;
}

/* UTF-16 name -> CP437 for the console; umlauts kept, other non-ASCII -> '?'. */
static void name_to_cp437(const uint8_t *u, uint32_t chars, char *out, size_t out_size)
{
    static const uint16_t from[] = { 0xE4, 0xF6, 0xFC, 0xC4, 0xD6, 0xDC, 0xDF };
    static const char to[] = { '\x84', '\x94', '\x81', '\x8E', '\x99', '\x9A', '\xE1' };
    size_t o = 0;
    for (uint32_t i = 0; i < chars && o + 1 < out_size; i++) {
        uint16_t c = rd16(u + 2 * i);
        char mapped = '?';
        if (c >= 0x20 && c < 0x7F)
            mapped = (char)c;
        for (int k = 0; k < 7; k++)
            if (c == from[k])
                mapped = to[k];
        if (c >= 0xD800 && c < 0xDC00 && i + 1 < chars && (rd16(u + 2 * i + 2) & 0xFC00) == 0xDC00)
            i++; /* surrogate pair: one character */
        out[o++] = mapped;
    }
    out[o] = 0;
}

/* Case folding in CP437: ASCII and the umlaut pairs. */
static uint8_t fold(uint8_t c)
{
    if (c >= 'a' && c <= 'z')
        return (uint8_t)(c - 32);
    if (c == 0x84)
        return 0x8E;
    if (c == 0x94)
        return 0x99;
    if (c == 0x81)
        return 0x9A;
    return c;
}

/* Name of a $FILE_NAME index key; 0 if the key is malformed. */
static int key_name(const uint8_t *key, uint32_t key_len, char name[256], uint32_t *ns)
{
    if (key_len < 0x42 || 0x42 + 2u * key[0x40] > key_len)
        return 0;
    *ns = key[0x41];
    name_to_cp437(key + 0x42, key[0x40], name, 256);
    return 1;
}

typedef int (*entry_fn)(const uint8_t *key, uint32_t key_len, uint64_t ref, void *ctx);

struct index {
    struct attr root, alloc;
    uint32_t block_size, shift, alt_shift, visited, max_visits;
    entry_fn fn;
    void *ctx;
};

static int walk_child(struct index *ix, uint64_t vcn, int depth);

/* Walks one node in order: subnode first, then the entry. -1 error, 1 stopped. */
static int walk_entries(struct index *ix, const uint8_t *hdr, uint32_t avail, int depth)
{
    if (avail < 16)
        return -1;
    uint32_t pos = rd32(hdr), total = rd32(hdr + 4);
    if (pos < 16 || total > avail || pos > total)
        return -1;
    for (;;) {
        if (pos + 16 > total)
            return -1; /* no end entry */
        const uint8_t *e = hdr + pos;
        uint32_t elen = rd16(e + 8), klen = rd16(e + 10), flags = e[12];
        uint32_t room = (flags & 1) ? 24 : 16;
        if (elen < room || (elen & 7) || elen > total - pos)
            return -1;
        if (flags & 1) {
            int r = walk_child(ix, rd64(e + elen - 8), depth + 1);
            if (r)
                return r;
        }
        if (flags & 2)
            return 0; /* end entry: no key */
        if (klen > elen - room)
            return -1;
        if (ix->fn(e + 16, klen, rd64(e), ix->ctx))
            return 1;
        pos += elen;
    }
}

static int load_block(struct index *ix, uint64_t vcn, uint8_t *b)
{
    for (int k = 0; k < 2; k++) {
        uint32_t sh = k ? ix->alt_shift : ix->shift;
        if (k && sh == ix->shift)
            break;
        if (vcn > (ix->alloc.size >> sh))
            continue;
        uint64_t off = vcn << sh;
        if (ix->block_size > ix->alloc.size || off > ix->alloc.size - ix->block_size)
            continue;
        if (attr_read(&ix->alloc, off, ix->block_size, b))
            return -1;
        if (rd64(b + 0x10) == vcn && !fixup(b, ix->block_size, "INDX"))
            return 0;
    }
    return -1;
}

static int walk_child(struct index *ix, uint64_t vcn, int depth)
{
    if (!ix->alloc.found || depth > MAX_DEPTH || ++ix->visited > ix->max_visits)
        return -1;
    uint8_t *b = kmalloc(ix->block_size);
    if (!b)
        return -1;
    int r = load_block(ix, vcn, b);
    if (!r)
        r = walk_entries(ix, b + 0x18, ix->block_size - 0x18, depth);
    kfree(b);
    return r;
}

/* Calls fn for every entry of directory dir in index order until it returns nonzero. */
static const char *index_walk(uint64_t dir, entry_fn fn, void *ctx)
{
    struct index ix;
    const char *err;
    memset(&ix, 0, sizeof(ix));
    ix.fn = fn;
    ix.ctx = ctx;
    if ((err = find_attr(dir, AT_INDEX_ROOT, "$I30", &ix.root)) == NULL) {
        if (!ix.root.found)
            err = "not a directory";
        else if (!ix.root.resident || ix.root.size < 0x20 || rd32(ix.root.value) != AT_FILE_NAME)
            err = "damaged NTFS directory index";
    }
    if (!err && (err = find_attr(dir, AT_INDEX_ALLOC, "$I30", &ix.alloc)) == NULL) {
        uint32_t bs = rd32(ix.root.value + 8);
        if (bs < 512 || bs > 65536 || (bs & (bs - 1)) || (ix.alloc.found && ix.alloc.resident) ||
            (ix.alloc.found && (ix.alloc.flags & (ATTR_COMPRESSED | ATTR_ENCRYPTED)))) {
            err = "damaged NTFS directory index";
        } else {
            ix.block_size = bs;
            /* Subnode VCNs count clusters, or smaller units if a block is smaller than a
               cluster: 512 bytes (ntfs-3g) or one sector (Linux). Both are tried. */
            ix.shift = bs >= fs.cluster_size ? fs.cluster_shift : 9;
            ix.alt_shift = bs >= fs.cluster_size ? fs.cluster_shift : log2u(fs.bps);
            ix.max_visits = (uint32_t)(ix.alloc.size / bs) + 1;
            if (walk_entries(&ix, ix.root.value + 16, (uint32_t)ix.root.size - 16, 0) < 0)
                err = "damaged NTFS directory index";
        }
    }
    attr_free(&ix.root);
    attr_free(&ix.alloc);
    return err;
}

struct find_ctx {
    const char *name;
    size_t len;
    uint64_t ref;
    int found;
};

static int find_entry(const uint8_t *key, uint32_t key_len, uint64_t ref, void *ctx)
{
    struct find_ctx *c = ctx;
    char name[256];
    uint32_t ns;
    if (!key_name(key, key_len, name, &ns))
        return 0;
    size_t n = 0;
    while (n < c->len && name[n] && fold((uint8_t)name[n]) == fold((uint8_t)c->name[n]))
        n++;
    if (n != c->len || name[n])
        return 0;
    c->ref = ref;
    c->found = 1;
    return 1;
}

/* Resolves an absolute path; rec gets the target's base record. */
static const char *lookup(const char *path, uint64_t *no, uint8_t *rec)
{
    uint64_t ref = REC_ROOT;
    const char *err = entry_record(ref, rec);
    while (!err && *path) {
        while (*path == '/')
            path++;
        size_t len = 0;
        while (path[len] && path[len] != '/')
            len++;
        if (!len)
            break;
        if (!(rd16(rec + 0x16) & REC_IS_DIR))
            return "not a directory";
        struct find_ctx c = { path, len, 0, 0 };
        if ((err = index_walk(ref & REF_MASK, find_entry, &c)) != NULL)
            return err;
        if (!c.found)
            return "not found";
        ref = c.ref;
        err = entry_record(ref, rec);
        path += len;
    }
    *no = ref & REF_MASK;
    return err;
}

struct list_ctx {
    int root;
    uint8_t *rec;
};

static int list_entry(const uint8_t *key, uint32_t key_len, uint64_t ref, void *ctx)
{
    struct list_ctx *c = ctx;
    struct attr d;
    char name[256];
    uint32_t ns;
    if (!key_name(key, key_len, name, &ns) || ns == 2) /* DOS 8.3 alias */
        return 0;
    if (!strcmp(name, ".") || (c->root && name[0] == '$'))
        return 0;
    if (entry_record(ref, c->rec)) {
        kprintf("     ?      %s\n", name);
    } else if (rd16(c->rec + 0x16) & REC_IS_DIR) {
        kprintf("     <DIR>  %s\n", name);
    } else if (!find_attr(ref & REF_MASK, AT_DATA, "", &d) && d.found) {
        kprintf("%u  %s\n", d.size, name);
        attr_free(&d);
    } else {
        kprintf("%u  %s\n", rd64(key + 0x30), name); /* size cached in the index */
    }
    return 0;
}

static void ntfs_unmount(void)
{
    kfree(fs.mft.r);
    kfree(fs.sector);
    memset(&fs, 0, sizeof(fs));
}

/* Prints warnings about a dirty volume or a hibernated Windows. */
static void check_state(uint8_t *rec)
{
    struct attr a;
    uint64_t no;
    uint8_t sig[4];
    if (!find_attr(REC_VOLUME, AT_VOLUME_INFO, "", &a) && a.found && a.resident && a.size >= 12 &&
        (rd16(a.value + 0x0A) & 1))
        kprintf("NTFS warning: volume is marked dirty (not shut down cleanly or chkdsk pending), "
                "contents may be inconsistent\n");
    attr_free(&a);
    if (!lookup("/hiberfil.sys", &no, rec) && !(rd16(rec + 0x16) & REC_IS_DIR) &&
        !find_attr(no, AT_DATA, "", &a) && a.found && a.size >= 4 &&
        !(a.flags & (ATTR_COMPRESSED | ATTR_ENCRYPTED)) && !attr_read(&a, 0, 4, sig) &&
        (same(sig, "hibr", 4) || same(sig, "HIBR", 4) || same(sig, "wake", 4) || same(sig, "WAKE", 4)))
        kprintf("NTFS warning: Windows is hibernated or uses Fast Startup, contents may be stale "
                "(shut Windows down fully before relying on them)\n");
    attr_free(&a);
}

static const char *ntfs_mount(struct volume *v, int writable)
{
    uint8_t bs[512];
    uint8_t *rec = NULL;
    struct attr mft;
    const char *err = NULL;

    ntfs_unmount();
    if (v->sectors < 16 || v->disk->read(v->disk, v->start, 1, bs) || !same(bs + 3, "NTFS    ", 8))
        return "not recognized";
    if (writable)
        return "NTFS is read-only in DerpOS";

    uint32_t bps = rd16(bs + 0x0B), raw = bs[0x0D], spc = 0;
    if (raw <= 0x80)
        spc = raw;
    else if (256 - raw <= 12)
        spc = 1u << (256 - raw); /* negative exponent: 2^n sectors */
    int32_t rec_c = (int8_t)bs[0x40], idx_c = (int8_t)bs[0x44];
    uint64_t total = rd64(bs + 0x28), mft_lcn = rd64(bs + 0x30);
    if (bs[510] != 0x55 || bs[511] != 0xAA || (bps != 512 && bps != 1024 && bps != 2048 && bps != 4096) ||
        !spc || (spc & (spc - 1)) || (uint64_t)bps * spc > (2u << 20) || !total || total >> 48)
        return "damaged NTFS boot sector";

    fs.vol = v;
    fs.bps = bps;
    fs.cluster_size = bps * spc;
    fs.cluster_shift = log2u(fs.cluster_size);
    fs.rec_size = rec_c > 0 ? (rec_c <= 64 ? (uint32_t)rec_c * fs.cluster_size : 0)
                            : (-rec_c <= 16 ? 1u << -rec_c : 0);
    fs.idx_size = idx_c > 0 ? (idx_c <= 64 ? (uint32_t)idx_c * fs.cluster_size : 0)
                            : (-idx_c <= 16 ? 1u << -idx_c : 0);
    fs.bytes = v->sectors * SECTOR_SIZE;
    if (total * bps < fs.bytes)
        fs.bytes = total * bps; /* never read past the partition or the filesystem */
    fs.clusters = fs.bytes >> fs.cluster_shift;
    fs.sector = kmalloc(SECTOR_SIZE);
    if (fs.rec_size < 1024 || fs.rec_size > 65536 || (fs.rec_size & (fs.rec_size - 1)) ||
        fs.idx_size < 512 || fs.idx_size > 65536 || (fs.idx_size & (fs.idx_size - 1)) ||
        mft_lcn >= fs.clusters) {
        ntfs_unmount();
        return "damaged NTFS boot sector";
    }
    rec = kmalloc(fs.rec_size);
    if (!rec || !fs.sector) {
        kfree(rec);
        ntfs_unmount();
        return NO_MEM;
    }

    /* Bootstrap: record 0 lies at the start of the MFT. Its first $DATA piece maps
       the MFT far enough to reach $MFT's extension records, if any. */
    uint64_t first_len = (fs.rec_size + fs.cluster_size - 1) >> fs.cluster_shift;
    memset(&mft, 0, sizeof(mft));
    if (first_len > fs.clusters - mft_lcn || push_run(&fs.mft, 0, first_len, mft_lcn)) {
        err = DAMAGED;
        goto fail;
    }
    fs.mft_records = 1;
    const uint8_t *a;
    if ((err = read_record(REC_MFT, rec)) != NULL)
        goto fail;
    if (!(a = find_in_record(rec, AT_DATA, "", 0, 0)) || !a[8] || (err = add_piece(a, &mft, 1)) != NULL) {
        err = err ? err : "damaged $MFT";
        goto fail;
    }
    for (int pass = 0; pass < 2; pass++) {
        uint64_t covered = mft.end_vcn << fs.cluster_shift;
        kfree(fs.mft.r);
        fs.mft = mft.rl; /* take over the runs */
        memset(&mft.rl, 0, sizeof(mft.rl));
        fs.mft_records = (mft.size < covered ? mft.size : covered) / fs.rec_size;
        attr_free(&mft);
        if (pass == 0 && ((err = find_attr(REC_MFT, AT_DATA, "", &mft)) != NULL || !mft.found ||
                          mft.resident || (mft.flags & (ATTR_COMPRESSED | ATTR_ENCRYPTED)))) {
            err = err ? err : "damaged $MFT";
            goto fail;
        }
    }
    if (fs.mft_records < 16) {
        err = "damaged $MFT";
        goto fail;
    }
    if ((err = entry_record(REC_ROOT, rec)) != NULL || !(rd16(rec + 0x16) & REC_IS_DIR)) {
        err = "damaged NTFS: no root directory";
        goto fail;
    }
    check_state(rec);
    kfree(rec);
    return NULL;
fail:
    attr_free(&mft);
    kfree(rec);
    ntfs_unmount();
    return err;
}

static const char *ntfs_check_dir(const char *path)
{
    uint64_t no;
    if (!fs.vol)
        return "nothing mounted";
    uint8_t *rec = kmalloc(fs.rec_size);
    if (!rec)
        return NO_MEM;
    const char *err = lookup(path, &no, rec);
    if (!err && !(rd16(rec + 0x16) & REC_IS_DIR))
        err = "not a directory";
    kfree(rec);
    return err;
}

static const char *ntfs_list(const char *path)
{
    uint64_t no;
    if (!fs.vol)
        return "nothing mounted";
    struct list_ctx c = { 0, kmalloc(fs.rec_size) };
    if (!c.rec)
        return NO_MEM;
    const char *err = lookup(path, &no, c.rec);
    if (!err && !(rd16(c.rec + 0x16) & REC_IS_DIR))
        err = "not a directory";
    c.root = no == REC_ROOT;
    if (!err)
        err = index_walk(no, list_entry, &c);
    kfree(c.rec);
    return err;
}

/* Refuses files whose unnamed $DATA is not their real content. */
static const char *check_special(uint64_t no, const uint8_t *rec)
{
    const uint8_t *si = find_in_record(rec, AT_STANDARD_INFO, "", 0, 0);
    if (si && !si[8] && rd32(si + 0x10) >= 0x24) {
        uint32_t fa = rd32(si + rd16(si + 0x14) + 0x20);
        if (fa & FA_ENCRYPTED)
            return COMPRESSED;
        if (fa & (FA_OFFLINE | FA_RECALL_ON_OPEN | FA_RECALL_ON_ACCESS))
            return "file content is not stored locally (cloud placeholder)";
    }
    struct attr rp;
    uint8_t tagb[4];
    const char *err = find_attr(no, AT_REPARSE, "", &rp);
    if (!err && rp.found) {
        uint32_t tag = 0;
        if (rp.size >= 4 && !attr_read(&rp, 0, 4, tagb))
            tag = rd32(tagb);
        if (tag == TAG_WOF)
            err = COMPRESSED;
        else if (tag == TAG_SYMLINK || tag == TAG_MOUNT_POINT)
            err = "is a symbolic link or junction (not followed)";
        else if (tag == TAG_DEDUP)
            err = "deduplicated NTFS files are not supported";
    }
    attr_free(&rp);
    return err;
}

static const char *ntfs_read_file(const char *path, uint8_t **data, uint32_t *size)
{
    struct attr d;
    uint64_t no;
    if (!fs.vol)
        return "nothing mounted";
    uint8_t *rec = kmalloc(fs.rec_size);
    if (!rec)
        return NO_MEM;
    memset(&d, 0, sizeof(d));
    const char *err = lookup(path, &no, rec);
    if (!err && (rd16(rec + 0x16) & REC_IS_DIR))
        err = "is a directory";
    if (!err)
        err = check_special(no, rec);
    if (!err && !(err = find_attr(no, AT_DATA, "", &d)) && !d.found)
        err = "file has no data stream";
    if (!err && ((d.flags & (ATTR_COMPRESSED | ATTR_ENCRYPTED)) ||
                 (!d.resident && d.cunit && !(d.flags & ATTR_SPARSE))))
        err = COMPRESSED;
    if (!err && d.size > MAX_FILE)
        err = "file too large (limit 32 MiB)";
    if (!err) {
        uint8_t *buf = kmalloc((size_t)d.size + 1);
        if (!buf) {
            err = NO_MEM;
        } else if (attr_read(&d, 0, d.size, buf)) {
            kfree(buf);
            err = "read error or damaged runlist";
        } else {
            buf[d.size] = 0;
            *data = buf;
            *size = (uint32_t)d.size;
        }
    }
    attr_free(&d);
    kfree(rec);
    return err;
}

const struct filesystem ntfs_fs = {
    "NTFS", ntfs_mount, ntfs_unmount, ntfs_list, ntfs_check_dir, ntfs_read_file,
    NULL, NULL, NULL,
};
