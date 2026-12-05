/* ext2/3/4, read-only. Field offsets follow the kernel.org "ext4 Data Structures
   and Algorithms" documentation (superblock, group descriptors, inode, extent
   tree, linear directories). Every on-disk value is treated as untrusted. */
#include "storage.h"

/* INCOMPAT features we can read. */
#define INC_FILETYPE   0x0002
#define INC_RECOVER    0x0004
#define INC_META_BG    0x0010
#define INC_EXTENTS    0x0040
#define INC_64BIT      0x0080
#define INC_MMP        0x0100
#define INC_FLEX_BG    0x0200
#define INC_EA_INODE   0x0400
#define INC_CSUM_SEED  0x2000
#define INC_LARGEDIR   0x4000
#define INC_INLINE     0x8000
#define INC_ENCRYPT    0x10000
#define INC_CASEFOLD   0x20000
#define INC_SUPPORTED (INC_FILETYPE | INC_RECOVER | INC_META_BG | INC_EXTENTS | INC_64BIT | \
                       INC_MMP | INC_FLEX_BG | INC_EA_INODE | INC_CSUM_SEED | INC_LARGEDIR | \
                       INC_INLINE | INC_ENCRYPT | INC_CASEFOLD)
#define RO_SPARSE_SUPER 0x0001

#define FL_ENCRYPT 0x800
#define FL_EXTENTS 0x80000
#define FL_INLINE  0x10000000

#define S_IFMT  0xF000
#define S_IFDIR 0x4000
#define S_IFREG 0x8000
#define S_IFLNK 0xA000

#define ROOT_INODE 2
#define MAX_DIR (8u * 1024 * 1024)

static struct {
    struct volume *vol;
    uint32_t block_size, sectors_per_block, inodes_per_group, blocks_per_group;
    uint32_t inode_size, desc_size, first_data_block, groups, first_meta_bg, sparse_super;
    uint32_t inodes_count, incompat;
    uint64_t blocks;
    uint8_t *block; /* scratch block for small reads */
} fs;

struct inode {
    uint16_t mode;
    uint32_t flags;
    uint64_t size;
    uint8_t i_block[60];
};

static uint16_t rd16(const uint8_t *p) { return *(const uint16_t *)p; }
static uint32_t rd32(const uint8_t *p) { return *(const uint32_t *)p; }

static int read_blocks(uint64_t block, uint32_t count, void *buf)
{
    if (!count || block >= fs.blocks || count > fs.blocks - block)
        return -1;
    uint64_t sector = block * fs.sectors_per_block;
    uint64_t sectors = (uint64_t)count * fs.sectors_per_block;
    if (sector + sectors > fs.vol->sectors || sectors > 0xFFFFFFFFu)
        return -1;
    return fs.vol->disk->read(fs.vol->disk, fs.vol->start + sector, (uint32_t)sectors, buf);
}

/* Small reads (descriptors, inodes) through the scratch block. */
static int read_bytes(uint64_t offset, uint32_t len, void *out)
{
    uint8_t *dst = out;
    while (len) {
        uint32_t in = (uint32_t)(offset % fs.block_size);
        uint32_t n = fs.block_size - in < len ? fs.block_size - in : len;
        if (read_blocks(offset / fs.block_size, 1, fs.block))
            return -1;
        memcpy(dst, fs.block + in, n);
        dst += n;
        offset += n;
        len -= n;
    }
    return 0;
}

static int is_power_of(uint32_t n, uint32_t base)
{
    while (n > 1 && n % base == 0)
        n /= base;
    return n == 1;
}

static int group_has_super(uint32_t g)
{
    if (!fs.sparse_super || g <= 1)
        return 1;
    return is_power_of(g, 3) || is_power_of(g, 5) || is_power_of(g, 7);
}

static int inode_table_block(uint32_t group, uint64_t *block)
{
    uint32_t per_block = fs.block_size / fs.desc_size;
    uint64_t desc_block;
    uint8_t d[64];

    if (group >= fs.groups)
        return -1;
    if ((fs.incompat & INC_META_BG) && group / per_block >= fs.first_meta_bg) {
        /* meta_bg: one descriptor block at the start of each meta group */
        uint32_t first = group / per_block * per_block;
        desc_block = fs.first_data_block + (uint64_t)first * fs.blocks_per_group +
                     (group_has_super(first) ? 1 : 0);
    } else {
        desc_block = fs.first_data_block + 1 + group / per_block;
    }
    if (read_bytes(desc_block * fs.block_size + (uint64_t)(group % per_block) * fs.desc_size,
                   fs.desc_size, d))
        return -1;
    *block = rd32(d + 0x08);                       /* bg_inode_table_lo */
    if (fs.desc_size >= 64)
        *block |= (uint64_t)rd32(d + 0x28) << 32;  /* bg_inode_table_hi */
    return 0;
}

static const char *read_inode(uint32_t ino, struct inode *out)
{
    uint8_t raw[160];
    uint64_t table;
    if (ino < 1 || ino > fs.inodes_count)
        return "bad inode number";
    uint32_t group = (ino - 1) / fs.inodes_per_group, index = (ino - 1) % fs.inodes_per_group;
    if (inode_table_block(group, &table))
        return "I/O error";
    uint32_t len = fs.inode_size < sizeof(raw) ? fs.inode_size : sizeof(raw);
    if (read_bytes(table * fs.block_size + (uint64_t)index * fs.inode_size, len, raw))
        return "I/O error";
    out->mode = rd16(raw + 0x00);
    out->size = rd32(raw + 0x04) | ((uint64_t)rd32(raw + 0x6C) << 32);
    out->flags = rd32(raw + 0x20);
    memcpy(out->i_block, raw + 0x28, 60);
    return NULL;
}

/* Copies the part of [lblock, lblock+count) -> pblock that lies inside size. */
struct reader {
    uint8_t *data;
    uint64_t size;
    uint8_t *tmp; /* one block */
};

static int copy_run(struct reader *r, uint64_t lblock, uint64_t pblock, uint64_t count)
{
    uint64_t bs = fs.block_size;
    while (count && lblock * bs < r->size) {
        uint64_t whole = (r->size - lblock * bs) / bs; /* full blocks still inside size */
        if (whole) {
            uint64_t n = count < whole ? count : whole;
            if (n > 256)
                n = 256;
            if (read_blocks(pblock, (uint32_t)n, r->data + lblock * bs))
                return -1;
            lblock += n;
            pblock += n;
            count -= n;
        } else { /* last partial block */
            if (read_blocks(pblock, 1, r->tmp))
                return -1;
            memcpy(r->data + lblock * bs, r->tmp, (size_t)(r->size - lblock * bs));
            return 0;
        }
    }
    return 0;
}

static int walk_extents(struct reader *r, const uint8_t *node, uint32_t node_len, int depth_left)
{
    if (node_len < 12 || rd16(node) != 0xF30A) /* eh_magic */
        return -1;
    uint32_t entries = rd16(node + 2), depth = rd16(node + 6);
    if (entries > (node_len - 12) / 12 || depth > 5 || (int)depth > depth_left)
        return -1;
    for (uint32_t i = 0; i < entries; i++) {
        const uint8_t *e = node + 12 + i * 12;
        if (depth == 0) {
            uint32_t len = rd16(e + 4);
            int uninit = len > 32768;
            if (uninit)
                len -= 32768; /* unwritten extent: reads as zeros */
            uint64_t start = ((uint64_t)rd16(e + 6) << 32) | rd32(e + 8);
            if (!uninit && copy_run(r, rd32(e), start, len))
                return -1;
        } else {
            uint64_t leaf = ((uint64_t)rd16(e + 8) << 32) | rd32(e + 4);
            uint8_t *child = kmalloc(fs.block_size);
            if (!child)
                return -1;
            int err = read_blocks(leaf, 1, child) ||
                      walk_extents(r, child, fs.block_size, (int)depth - 1);
            kfree(child);
            if (err)
                return -1;
        }
    }
    return 0;
}

/* Legacy block map: level 0 = data block, otherwise an indirect block. */
static int walk_map(struct reader *r, uint32_t block, int level, uint64_t *lblock)
{
    uint64_t span = 1, per = fs.block_size / 4;
    for (int i = 0; i < level; i++)
        span *= per;
    if (*lblock * fs.block_size >= r->size)
        return 0;
    if (!block) { /* hole */
        *lblock += span;
        return 0;
    }
    if (level == 0) {
        int err = copy_run(r, *lblock, block, 1);
        (*lblock)++;
        return err;
    }
    uint8_t *ind = kmalloc(fs.block_size);
    if (!ind)
        return -1;
    int err = read_blocks(block, 1, ind);
    for (uint64_t i = 0; !err && i < per; i++)
        err = walk_map(r, rd32(ind + i * 4), level - 1, lblock);
    kfree(ind);
    return err;
}

/* Reads the whole content of an inode (file, directory or symlink). */
static const char *read_data(const struct inode *in, uint64_t limit, uint8_t **data)
{
    struct reader r;
    if (in->flags & FL_ENCRYPT)
        return "encrypted file (fscrypt) not supported";
    if (in->flags & FL_INLINE)
        return "inline-data files not supported yet";
    if (in->size > limit)
        return "file too large (limit 32 MiB)";
    r.size = in->size;
    r.data = kmalloc((size_t)r.size + 1);
    r.tmp = kmalloc(fs.block_size);
    if (!r.data || !r.tmp) {
        kfree(r.data);
        kfree(r.tmp);
        return "out of memory";
    }
    memset(r.data, 0, (size_t)r.size + 1);

    int err = 0;
    if (in->flags & FL_EXTENTS) {
        err = walk_extents(&r, in->i_block, 60, 5);
    } else {
        uint64_t lblock = 0;
        for (int i = 0; i < 15 && !err; i++)
            err = walk_map(&r, rd32(in->i_block + i * 4), i < 12 ? 0 : i - 11, &lblock);
    }
    kfree(r.tmp);
    if (err) {
        kfree(r.data);
        return "read error or damaged block map";
    }
    *data = r.data;
    return NULL;
}

/* UTF-8 name -> CP437 for the console; umlauts kept, other non-ASCII -> '?'. */
static void name_to_cp437(const uint8_t *in, uint32_t len, char *out, size_t out_size)
{
    size_t o = 0;
    for (uint32_t i = 0; i < len && o + 1 < out_size; i++) {
        uint8_t c = in[i];
        if (c < 0x80) {
            out[o++] = (char)c;
            continue;
        }
        if (c == 0xC3 && i + 1 < len) {
            static const uint8_t from[] = { 0xA4, 0xB6, 0xBC, 0x84, 0x96, 0x9C, 0x9F };
            static const char to[] = { '\x84', '\x94', '\x81', '\x8E', '\x99', '\x9A', '\xE1' };
            char mapped = '?';
            for (int k = 0; k < 7; k++)
                if (in[i + 1] == from[k])
                    mapped = to[k];
            out[o++] = mapped;
            i++;
            continue;
        }
        out[o++] = '?';
        while (i + 1 < len && (in[i + 1] & 0xC0) == 0x80)
            i++;
    }
    out[o] = 0;
}

struct dirent {
    uint32_t inode;
    uint8_t type;
    char name[256];
};

/* Iterates a directory buffer. Returns 1 for each live entry. */
static int dir_next(const uint8_t *buf, uint64_t size, uint64_t *pos, struct dirent *e)
{
    while (*pos + 8 <= size) {
        const uint8_t *d = buf + *pos;
        uint32_t rec_len = rd16(d + 4), name_len = d[6];
        if (rec_len < 8 || *pos + rec_len > size || 8 + name_len > rec_len) {
            *pos = size; /* corrupt: stop */
            return 0;
        }
        *pos += rec_len;
        e->inode = rd32(d);
        if (!e->inode || !name_len) /* deleted, htree node or checksum tail */
            continue;
        e->type = (fs.incompat & INC_FILETYPE) ? d[7] : 0;
        name_to_cp437(d + 8, name_len, e->name, sizeof(e->name));
        return 1;
    }
    return 0;
}

static const char *lookup(const char *path, uint32_t *ino_out, struct inode *in)
{
    uint32_t ino = ROOT_INODE;
    const char *err = read_inode(ino, in);
    while (!err && *path) {
        while (*path == '/')
            path++;
        size_t len = 0;
        while (path[len] && path[len] != '/')
            len++;
        if (!len)
            break;
        if ((in->mode & S_IFMT) != S_IFDIR)
            return "not a directory";
        uint8_t *buf;
        if ((err = read_data(in, MAX_DIR, &buf)) != NULL)
            return err;
        struct dirent e;
        uint64_t pos = 0;
        int found = 0;
        while (!found && dir_next(buf, in->size, &pos, &e)) {
            size_t n = 0;
            while (n < len && e.name[n] == path[n])
                n++;
            found = n == len && !e.name[len];
        }
        kfree(buf);
        if (!found)
            return "not found";
        ino = e.inode;
        err = read_inode(ino, in);
        path += len;
    }
    *ino_out = ino;
    return err;
}

static void ext4_unmount(void)
{
    kfree(fs.block);
    memset(&fs, 0, sizeof(fs));
}

static const char *ext4_mount(struct volume *v, int writable)
{
    uint8_t sb[1024];
    ext4_unmount();
    if (v->sectors < 4 || v->disk->read(v->disk, v->start + 2, 2, sb) || rd16(sb + 0x38) != 0xEF53)
        return "not recognized";

    uint32_t log_block = rd32(sb + 0x18), incompat = rd32(sb + 0x60);
    if (writable)
        return "ext4 is read-only in DerpOS";
    if (incompat & ~INC_SUPPORTED)
        return "unsupported ext4 features";
    if (incompat & INC_RECOVER)
        return "journal needs recovery: boot Linux once and shut it down cleanly";
    if (log_block > 6)
        return "unsupported block size";

    fs.vol = v;
    fs.incompat = incompat;
    fs.block_size = 1024u << log_block;
    fs.sectors_per_block = fs.block_size / SECTOR_SIZE;
    fs.inodes_count = rd32(sb + 0x00);
    fs.blocks = rd32(sb + 0x04);
    if (incompat & INC_64BIT)
        fs.blocks |= (uint64_t)rd32(sb + 0x150) << 32;
    fs.first_data_block = rd32(sb + 0x14);
    fs.blocks_per_group = rd32(sb + 0x20);
    fs.inodes_per_group = rd32(sb + 0x28);
    fs.inode_size = rd32(sb + 0x4C) >= 1 ? rd16(sb + 0x58) : 128; /* rev_level */
    fs.desc_size = (incompat & INC_64BIT) ? rd16(sb + 0xFE) : 32;
    fs.first_meta_bg = rd32(sb + 0x104);
    fs.sparse_super = (rd32(sb + 0x64) & RO_SPARSE_SUPER) != 0;

    if (fs.blocks > v->sectors / fs.sectors_per_block)
        fs.blocks = v->sectors / fs.sectors_per_block; /* never read past the partition */
    if (!fs.blocks_per_group || !fs.inodes_per_group || fs.inode_size < 128 ||
        fs.inode_size > fs.block_size || (fs.inode_size & (fs.inode_size - 1)) ||
        fs.desc_size < 32 || fs.desc_size > 64 || (fs.desc_size & (fs.desc_size - 1)) ||
        fs.first_data_block >= fs.blocks) {
        memset(&fs, 0, sizeof(fs));
        return "damaged ext4 superblock";
    }
    fs.groups = (uint32_t)((fs.blocks - fs.first_data_block + fs.blocks_per_group - 1) /
                           fs.blocks_per_group);
    fs.block = kmalloc(fs.block_size);
    if (!fs.block) {
        memset(&fs, 0, sizeof(fs));
        return "out of memory";
    }

    struct inode root;
    if (read_inode(ROOT_INODE, &root) || (root.mode & S_IFMT) != S_IFDIR) {
        ext4_unmount();
        return "damaged ext4: no root directory";
    }
    return NULL;
}

static const char *ext4_check_dir(const char *path)
{
    struct inode in;
    uint32_t ino;
    if (!fs.vol)
        return "nothing mounted";
    const char *err = lookup(path, &ino, &in);
    if (err)
        return err;
    return (in.mode & S_IFMT) == S_IFDIR ? NULL : "not a directory";
}

static const char *ext4_list(const char *path)
{
    struct inode dir, in;
    struct dirent e;
    uint32_t ino;
    uint8_t *buf;
    const char *err = ext4_check_dir(path);
    if (err || (err = lookup(path, &ino, &dir)) != NULL || (err = read_data(&dir, MAX_DIR, &buf)) != NULL)
        return err;

    uint64_t pos = 0;
    while (dir_next(buf, dir.size, &pos, &e)) {
        if (read_inode(e.inode, &in)) {
            kprintf("     ?      %s\n", e.name);
        } else if ((in.mode & S_IFMT) == S_IFDIR) {
            kprintf("     <DIR>  %s\n", e.name);
        } else if ((in.mode & S_IFMT) == S_IFLNK) {
            uint8_t *target = NULL;
            char shown[128];
            if (in.size < 60 && !(in.flags & (FL_EXTENTS | FL_INLINE))) { /* fast symlink */
                name_to_cp437(in.i_block, (uint32_t)in.size, shown, sizeof(shown));
            } else if (in.size < sizeof(shown) && !read_data(&in, sizeof(shown), &target)) {
                name_to_cp437(target, (uint32_t)in.size, shown, sizeof(shown));
                kfree(target);
            } else {
                memcpy(shown, "?", 2);
            }
            kprintf("     <LNK>  %s -> %s\n", e.name, shown);
        } else {
            kprintf("%u  %s\n", in.size, e.name);
        }
    }
    kfree(buf);
    return NULL;
}

static const char *ext4_read_file(const char *path, uint8_t **data, uint32_t *size)
{
    struct inode in;
    uint32_t ino;
    if (!fs.vol)
        return "nothing mounted";
    const char *err = lookup(path, &ino, &in);
    if (err)
        return err;
    if ((in.mode & S_IFMT) == S_IFDIR)
        return "is a directory";
    if ((in.mode & S_IFMT) == S_IFLNK)
        return "is a symbolic link (not followed yet)";
    if ((in.mode & S_IFMT) != S_IFREG)
        return "not a regular file";
    if ((err = read_data(&in, MAX_FILE, data)) != NULL)
        return err;
    *size = (uint32_t)in.size;
    return NULL;
}

const struct filesystem ext4_fs = {
    "ext4", ext4_mount, ext4_unmount, ext4_list, ext4_check_dir, ext4_read_file,
    NULL, NULL, NULL,
};
