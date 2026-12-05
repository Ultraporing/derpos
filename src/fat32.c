/* FAT32. Reads long names; creates 8.3 names only. Read-only unless asked. */
#include "storage.h"

#define END_OF_CHAIN 0x0FFFFFF8u

#define ATTR_READ_ONLY 0x01
#define ATTR_VOLUME    0x08
#define ATTR_DIR       0x10
#define ATTR_ARCHIVE   0x20
#define ATTR_LFN       0x0F

static struct {
    struct volume *vol;
    int writable, fsinfo_invalidated;
    uint32_t spc, fat_start, fat_sectors, fats, data_start, clusters, root, fsinfo;
} fs;

struct entry {
    char name[256];
    uint8_t attr;
    uint32_t cluster, size;
    /* Location of the 8.3 entry and of the first long name entry. */
    uint32_t dir, index, first_index;
};

static uint16_t rd16(const uint8_t *p) { return *(const uint16_t *)p; }
static uint32_t rd32(const uint8_t *p) { return *(const uint32_t *)p; }
static void wr16(uint8_t *p, uint32_t v) { *(uint16_t *)p = (uint16_t)v; }
static void wr32(uint8_t *p, uint32_t v) { *(uint32_t *)p = v; }

static int vol_read(uint64_t sector, uint32_t count, void *buf)
{
    if (sector + count > fs.vol->sectors)
        return -1;
    return fs.vol->disk->read(fs.vol->disk, fs.vol->start + sector, count, buf);
}

static int vol_write(uint64_t sector, uint32_t count, const void *buf)
{
    if (!fs.writable || !sector || sector + count > fs.vol->sectors)
        return -1;
    return fs.vol->disk->write(fs.vol->disk, fs.vol->start + sector, count, buf);
}

static int valid_cluster(uint32_t c) { return c >= 2 && c < fs.clusters + 2; }
static uint32_t cluster_sector(uint32_t c) { return fs.data_start + (c - 2) * fs.spc; }

static int fat_get(uint32_t c, uint32_t *value)
{
    uint8_t s[SECTOR_SIZE];
    if (!valid_cluster(c) || vol_read(fs.fat_start + c / 128, 1, s))
        return -1;
    *value = rd32(s + (c % 128) * 4) & 0x0FFFFFFF;
    return 0;
}

static int fat_set(uint32_t c, uint32_t value)
{
    uint8_t s[SECTOR_SIZE];
    if (!valid_cluster(c) || vol_read(fs.fat_start + c / 128, 1, s))
        return -1;
    uint32_t old = rd32(s + (c % 128) * 4);
    wr32(s + (c % 128) * 4, (old & 0xF0000000) | value);
    for (uint32_t f = 0; f < fs.fats; f++)
        if (vol_write(fs.fat_start + f * fs.fat_sectors + c / 128, 1, s))
            return -1;
    return 0;
}

/* The free cluster count is only a hint: mark it unknown instead of tracking it. */
static int invalidate_fsinfo(void)
{
    uint8_t s[SECTOR_SIZE];
    if (fs.fsinfo_invalidated || !fs.fsinfo || fs.fsinfo == 0xFFFF)
        return 0;
    if (vol_read(fs.fsinfo, 1, s))
        return -1;
    if (rd32(s) == 0x41615252 && rd32(s + 484) == 0x61417272) {
        wr32(s + 488, 0xFFFFFFFF);
        wr32(s + 492, 0xFFFFFFFF);
        if (vol_write(fs.fsinfo, 1, s))
            return -1;
    }
    fs.fsinfo_invalidated = 1;
    return 0;
}

static void free_chain(uint32_t c)
{
    for (uint32_t n = 0; valid_cluster(c) && n < fs.clusters; n++) {
        uint32_t next;
        if (fat_get(c, &next) || fat_set(c, 0))
            return;
        c = next;
    }
}

/* Allocates one cluster, marks it as end of chain and links it after prev. */
static uint32_t alloc_cluster(uint32_t prev)
{
    uint8_t s[SECTOR_SIZE];
    for (uint32_t c = 2; c < fs.clusters + 2; c++) {
        if ((c % 128 == 0 || c == 2) && vol_read(fs.fat_start + c / 128, 1, s))
            return 0;
        if (rd32(s + (c % 128) * 4) & 0x0FFFFFFF)
            continue;
        if (invalidate_fsinfo() || fat_set(c, 0x0FFFFFFF))
            return 0;
        if (prev && fat_set(prev, c))
            return 0;
        return c;
    }
    return 0;
}

static int zero_cluster(uint32_t c)
{
    uint8_t s[SECTOR_SIZE];
    memset(s, 0, sizeof(s));
    for (uint32_t i = 0; i < fs.spc; i++)
        if (vol_write(cluster_sector(c) + i, 1, s))
            return -1;
    return 0;
}

/* Sector holding directory entry `index` of the directory starting at `dir`. */
static int dir_sector(uint32_t dir, uint32_t index, uint32_t *sector)
{
    uint32_t per_cluster = fs.spc * 16, c = dir;
    if (index >= 65536)
        return -1;
    for (uint32_t skip = index / per_cluster; skip; skip--)
        if (fat_get(c, &c))
            return -1;
    if (!valid_cluster(c))
        return -1;
    *sector = cluster_sector(c) + (index % per_cluster) / 16;
    return 0;
}

static int dir_get(uint32_t dir, uint32_t index, uint8_t raw[32])
{
    uint8_t s[SECTOR_SIZE];
    uint32_t sector;
    if (dir_sector(dir, index, &sector) || vol_read(sector, 1, s))
        return -1;
    memcpy(raw, s + (index % 16) * 32, 32);
    return 0;
}

static int dir_put(uint32_t dir, uint32_t index, const uint8_t raw[32])
{
    uint8_t s[SECTOR_SIZE];
    uint32_t sector;
    if (dir_sector(dir, index, &sector) || vol_read(sector, 1, s))
        return -1;
    memcpy(s + (index % 16) * 32, raw, 32);
    return vol_write(sector, 1, s);
}

static uint8_t short_checksum(const uint8_t *n)
{
    uint8_t sum = 0;
    for (int i = 0; i < 11; i++)
        sum = (uint8_t)(((sum & 1) << 7) + (sum >> 1) + n[i]);
    return sum;
}

/* Reads the next entry at or after *index. Returns 1 if one was found. */
static int dir_next(uint32_t dir, uint32_t *index, struct entry *e)
{
    static const uint8_t lfn_pos[13] = { 1,3,5,7,9, 14,16,18,20,22,24, 28,30 };
    uint8_t raw[32], sum = 0;
    int have_long = 0;
    uint32_t first = 0;

    while (!dir_get(dir, *index, raw)) {
        uint32_t at = (*index)++;
        if (raw[0] == 0)
            return 0;
        if (raw[0] == 0xE5) {
            have_long = 0;
            continue;
        }
        if ((raw[11] & 0x3F) == ATTR_LFN) {
            uint32_t seq = raw[0] & 0x1F;
            if (raw[0] & 0x40) {
                memset(e->name, 0, sizeof(e->name));
                have_long = 1;
                sum = raw[13];
                first = at;
            }
            if (seq >= 1 && seq <= 20 && have_long && raw[13] == sum) {
                for (int i = 0; i < 13; i++) {
                    uint16_t ch = rd16(raw + lfn_pos[i]);
                    uint32_t pos = (seq - 1) * 13 + i;
                    if (ch && ch != 0xFFFF && pos < 255)
                        e->name[pos] = ch < 128 ? (char)ch : '?';
                }
            }
            continue;
        }
        if (raw[11] & ATTR_VOLUME) {
            have_long = 0;
            continue;
        }
        if (!have_long || sum != short_checksum(raw)) {
            int n = 0;
            for (int i = 0; i < 8 && raw[i] != ' '; i++) {
                char c = (char)raw[i];
                e->name[n++] = ((raw[12] & 0x08) && c >= 'A' && c <= 'Z') ? c + 32 : c;
            }
            if (raw[8] != ' ') {
                e->name[n++] = '.';
                for (int i = 8; i < 11 && raw[i] != ' '; i++) {
                    char c = (char)raw[i];
                    e->name[n++] = ((raw[12] & 0x10) && c >= 'A' && c <= 'Z') ? c + 32 : c;
                }
            }
            e->name[n] = 0;
            first = at;
        }
        e->attr = raw[11];
        e->cluster = ((uint32_t)rd16(raw + 20) << 16) | rd16(raw + 26);
        e->size = rd32(raw + 28);
        e->dir = dir;
        e->index = at;
        e->first_index = first;
        return 1;
    }
    return 0;
}

static char lower(char c) { return (c >= 'A' && c <= 'Z') ? c + 32 : c; }

static int name_equal(const char *a, const char *b, size_t blen)
{
    size_t i = 0;
    for (; i < blen; i++)
        if (!a[i] || lower(a[i]) != lower(b[i]))
            return 0;
    return !a[i];
}

static int dir_find(uint32_t dir, const char *name, size_t len, struct entry *e)
{
    uint32_t index = 0;
    while (dir_next(dir, &index, e))
        if (name_equal(e->name, name, len))
            return 1;
    return 0;
}

/* Paths are absolute and already normalized ("/", "/a/b"). */
static const char *resolve(const char *path, struct entry *e)
{
    memset(e, 0, sizeof(*e));
    e->attr = ATTR_DIR;
    e->cluster = fs.root;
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
        if (!dir_find(e->cluster, path, len, e))
            return "not found";
        path += len;
    }
    return NULL;
}

/* Splits a path into its parent directory and final component. */
static const char *resolve_parent(const char *path, uint32_t *dir, const char **leaf)
{
    char parent[256];
    struct entry e;
    size_t len = 0, cut = 0;
    for (; path[len]; len++)
        if (path[len] == '/')
            cut = len;
    if (len >= sizeof(parent) || !path[cut + 1])
        return "invalid path";
    memcpy(parent, path, cut);
    parent[cut] = 0;
    const char *err = resolve(parent, &e);
    if (err)
        return err;
    if (!(e.attr & ATTR_DIR))
        return "not a directory";
    *dir = e.cluster;
    *leaf = path + cut + 1;
    return NULL;
}

static const char *make_short_name(const char *name, uint8_t out[11], uint8_t *case_flags)
{
    int pos = 0, limit = 8, upper[2] = { 0, 0 }, low[2] = { 0, 0 }, part = 0;
    memset(out, ' ', 11);
    for (; *name; name++) {
        char c = *name;
        if (c == '.' && part == 0 && pos > 0) {
            part = 1;
            pos = 8;
            limit = 11;
            continue;
        }
        if (c >= 'a' && c <= 'z') {
            low[part] = 1;
            c -= 32;
        } else if (c >= 'A' && c <= 'Z') {
            upper[part] = 1;
        } else if (!((c >= '0' && c <= '9') || c == '_' || c == '-' || c == '~')) {
            return "only 8.3 names (a-z 0-9 _ - ~) can be created";
        }
        if (pos >= limit)
            return "name too long (8.3)";
        out[pos++] = (uint8_t)c;
    }
    if (out[0] == ' ')
        return "invalid name";
    *case_flags = (uint8_t)((low[0] && !upper[0] ? 0x08 : 0) | (low[1] && !upper[1] ? 0x10 : 0));
    return NULL;
}

/* Finds a free slot, growing the directory by one cluster if needed. */
static int dir_free_slot(uint32_t dir, uint32_t *index)
{
    uint8_t raw[32];
    uint32_t i;
    for (i = 0; !dir_get(dir, i, raw); i++) {
        if (raw[0] == 0 || raw[0] == 0xE5) {
            *index = i;
            return 0;
        }
    }
    if (i >= 65536)
        return -1;
    uint32_t last = dir, next;
    while (!fat_get(last, &next) && valid_cluster(next))
        last = next;
    uint32_t c = alloc_cluster(0);
    if (!c || zero_cluster(c) || fat_set(last, c))
        return -1;
    *index = i;
    return 0;
}

static void fill_entry(uint8_t raw[32], const uint8_t name[11], uint8_t flags,
                       uint8_t attr, uint32_t cluster, uint32_t size)
{
    memset(raw, 0, 32);
    memcpy(raw, name, 11);
    raw[11] = attr;
    raw[12] = flags;
    wr16(raw + 16, 0x5C21); /* no clock driver yet: fixed date 2026-01-01 */
    wr16(raw + 18, 0x5C21);
    wr16(raw + 24, 0x5C21);
    wr16(raw + 20, cluster >> 16);
    wr16(raw + 26, cluster);
    wr32(raw + 28, size);
}

static void fat_unmount(void);

static const char *fat_mount(struct volume *v, int writable)
{
    uint8_t s[SECTOR_SIZE];
    fat_unmount();
    fs.vol = v;
    if (vol_read(0, 1, s))
        goto io_error;

    uint32_t reserved = rd16(s + 14), total = rd32(s + 32);
    fs.spc = s[13];
    fs.fats = s[16];
    fs.fat_sectors = rd32(s + 36);
    if (s[510] != 0x55 || s[511] != 0xAA || rd16(s + 11) != SECTOR_SIZE || !fs.spc ||
        (fs.spc & (fs.spc - 1)) || !reserved || !fs.fats || fs.fats > 2 || rd16(s + 17) ||
        rd16(s + 22) || !fs.fat_sectors || total > v->sectors) {
        fs.vol = NULL;
        return "not recognized";
    }
    fs.fat_start = reserved;
    fs.data_start = reserved + fs.fats * fs.fat_sectors;
    if (total <= fs.data_start) {
        fs.vol = NULL;
        return "damaged FAT32 volume";
    }
    fs.clusters = (total - fs.data_start) / fs.spc;
    if (fs.clusters > fs.fat_sectors * 128 - 2)
        fs.clusters = fs.fat_sectors * 128 - 2;
    fs.root = rd32(s + 44);
    fs.fsinfo = rd16(s + 48) < reserved ? rd16(s + 48) : 0;
    if (!valid_cluster(fs.root)) {
        fs.vol = NULL;
        return "damaged FAT32 volume";
    }

    if (writable) {
        if (rd16(s + 40) & 0x80) {
            fs.vol = NULL;
            return "FAT mirroring is off: mount read-only";
        }
        if (vol_read(fs.fat_start, 1, s))
            goto io_error;
        if ((rd32(s + 4) & 0x0C000000) != 0x0C000000) {
            fs.vol = NULL;
            return "volume is marked dirty: check it first, or mount read-only";
        }
        fs.writable = 1;
    }
    return NULL;
io_error:
    fs.vol = NULL;
    return "I/O error";
}

static void fat_unmount(void)
{
    memset(&fs, 0, sizeof(fs));
}

static const char *fat_check_dir(const char *path)
{
    struct entry e;
    if (!fs.vol)
        return "nothing mounted";
    const char *err = resolve(path, &e);
    if (err)
        return err;
    return (e.attr & ATTR_DIR) ? NULL : "not a directory";
}

static const char *fat_list(const char *path)
{
    struct entry e, item;
    const char *err = fat_check_dir(path);
    if (err)
        return err;
    resolve(path, &e);
    uint32_t index = 0;
    while (dir_next(e.cluster, &index, &item)) {
        if (item.attr & ATTR_DIR)
            kprintf("     <DIR>  %s\n", item.name);
        else
            kprintf("%u  %s\n", (uint64_t)item.size, item.name);
    }
    return NULL;
}

static const char *fat_read_file(const char *path, uint8_t **data, uint32_t *size)
{
    struct entry e;
    if (!fs.vol)
        return "nothing mounted";
    const char *err = resolve(path, &e);
    if (err)
        return err;
    if (e.attr & ATTR_DIR)
        return "is a directory";
    if (e.size > MAX_FILE)
        return "file too large (limit 32 MiB)";

    uint32_t cluster_bytes = fs.spc * SECTOR_SIZE;
    uint32_t count = (e.size + cluster_bytes - 1) / cluster_bytes;
    uint8_t *buf = kmalloc((size_t)count * cluster_bytes + 1);
    if (!buf)
        return "out of memory";
    uint32_t c = e.cluster;
    for (uint32_t i = 0; i < count; i++) {
        if (!valid_cluster(c) || vol_read(cluster_sector(c), fs.spc, buf + (size_t)i * cluster_bytes) ||
            fat_get(c, &c)) {
            kfree(buf);
            return "read error or damaged cluster chain";
        }
    }
    *data = buf;
    *size = e.size;
    return NULL;
}

/* Writes data to a new chain. Returns 0 and frees it again on failure. */
static uint32_t write_chain(const uint8_t *data, uint32_t size)
{
    uint8_t s[SECTOR_SIZE];
    uint32_t first = 0, prev = 0, done = 0;
    while (done < size) {
        uint32_t c = alloc_cluster(prev);
        if (!c)
            goto fail;
        if (!first)
            first = c;
        prev = c;
        for (uint32_t i = 0; i < fs.spc && done < size; i++) {
            uint32_t n = size - done < SECTOR_SIZE ? size - done : SECTOR_SIZE;
            memset(s, 0, sizeof(s));
            memcpy(s, data + done, n);
            if (vol_write(cluster_sector(c) + i, 1, s))
                goto fail;
            done += n;
        }
    }
    return first;
fail:
    free_chain(first);
    return 0;
}

static const char *fat_write_file(const char *path, const void *data, uint32_t size)
{
    struct entry e;
    uint32_t dir, index, cluster = 0;
    const char *leaf, *err;
    uint8_t raw[32], name[11], flags = 0;

    if (!fs.vol)
        return "nothing mounted";
    if (!fs.writable)
        return "read-only (use: mount <volume> -w)";
    if ((err = resolve_parent(path, &dir, &leaf)) != NULL)
        return err;
    size_t len = 0;
    while (leaf[len])
        len++;
    int exists = dir_find(dir, leaf, len, &e);
    if (exists && (e.attr & (ATTR_DIR | ATTR_READ_ONLY)))
        return "is a directory or write protected";
    if (!exists && (err = make_short_name(leaf, name, &flags)) != NULL)
        return err;

    if (size && !(cluster = write_chain(data, size)))
        return "disk full or write error";

    if (exists) {
        /* New data first, then the entry, then release the old chain. */
        if (dir_get(dir, e.index, raw))
            return "I/O error";
        wr16(raw + 20, cluster >> 16);
        wr16(raw + 26, cluster);
        wr32(raw + 28, size);
        raw[11] |= ATTR_ARCHIVE;
        if (dir_put(dir, e.index, raw) || invalidate_fsinfo())
            return "I/O error";
        free_chain(e.cluster);
    } else {
        fill_entry(raw, name, flags, ATTR_ARCHIVE, cluster, size);
        if (dir_free_slot(dir, &index) || dir_put(dir, index, raw)) {
            free_chain(cluster);
            return "cannot create directory entry";
        }
    }
    return NULL;
}

static const char *fat_mkdir(const char *path)
{
    struct entry e;
    uint32_t dir, index;
    const char *leaf, *err;
    uint8_t raw[32], name[11], flags;

    if (!fs.vol)
        return "nothing mounted";
    if (!fs.writable)
        return "read-only (use: mount <volume> -w)";
    if ((err = resolve_parent(path, &dir, &leaf)) != NULL)
        return err;
    size_t len = 0;
    while (leaf[len])
        len++;
    if (dir_find(dir, leaf, len, &e))
        return "already exists";
    if ((err = make_short_name(leaf, name, &flags)) != NULL)
        return err;

    uint32_t c = alloc_cluster(0);
    if (!c)
        return "disk full";
    if (zero_cluster(c))
        goto fail;
    fill_entry(raw, (const uint8_t *)".          ", 0, ATTR_DIR, c, 0);
    if (dir_put(c, 0, raw))
        goto fail;
    fill_entry(raw, (const uint8_t *)"..         ", 0, ATTR_DIR, dir == fs.root ? 0 : dir, 0);
    if (dir_put(c, 1, raw))
        goto fail;
    fill_entry(raw, name, flags, ATTR_DIR, c, 0);
    if (dir_free_slot(dir, &index) || dir_put(dir, index, raw))
        goto fail;
    return NULL;
fail:
    free_chain(c);
    return "I/O error or disk full";
}

static const char *fat_remove(const char *path)
{
    struct entry e, item;
    uint8_t raw[32];

    if (!fs.vol)
        return "nothing mounted";
    if (!fs.writable)
        return "read-only (use: mount <volume> -w)";
    const char *err = resolve(path, &e);
    if (err)
        return err;
    if (!e.dir)
        return "cannot remove the root directory";
    if (e.attr & ATTR_READ_ONLY)
        return "write protected";
    if (e.attr & ATTR_DIR) {
        uint32_t index = 0;
        while (dir_next(e.cluster, &index, &item))
            if (strcmp(item.name, ".") && strcmp(item.name, ".."))
                return "directory not empty";
    }
    for (uint32_t i = e.first_index; i <= e.index; i++) {
        if (dir_get(e.dir, i, raw))
            return "I/O error";
        raw[0] = 0xE5;
        if (dir_put(e.dir, i, raw))
            return "I/O error";
    }
    if (invalidate_fsinfo())
        return "I/O error";
    free_chain(e.cluster);
    return NULL;
}

const struct filesystem fat32_fs = {
    "FAT32", fat_mount, fat_unmount, fat_list, fat_check_dir,
    fat_read_file, fat_write_file, fat_mkdir, fat_remove,
};
