/* Disk registry, GPT and MBR partition tables. */
#include "storage.h"

#define MAX_DISKS 8
#define MAX_VOLUMES 64

static struct disk *disks[MAX_DISKS];
static int disk_count;
static struct volume volumes[MAX_VOLUMES];
static int volume_count;

void disk_register(struct disk *d)
{
    if (disk_count < MAX_DISKS)
        disks[disk_count++] = d;
}

static uint32_t le32(const uint8_t *p) { return *(const uint32_t *)p; }
static uint64_t le64(const uint8_t *p) { return *(const uint64_t *)p; }

static int same(const uint8_t *a, const uint8_t *b, int n)
{
    while (n--)
        if (*a++ != *b++)
            return 0;
    return 1;
}

/* GUIDs in their on-disk byte order. */
static const struct { uint8_t guid[16]; const char *name; } gpt_types[] = {
    {{0x28,0x73,0x2A,0xC1,0x1F,0xF8,0xD2,0x11,0xBA,0x4B,0x00,0xA0,0xC9,0x3E,0xC9,0x3B}, "EFI system"},
    {{0x16,0xE3,0xC9,0xE3,0x5C,0x0B,0xB8,0x4D,0x81,0x7D,0xF9,0x2D,0xF0,0x02,0x15,0xAE}, "Microsoft reserved"},
    {{0xA2,0xA0,0xD0,0xEB,0xE5,0xB9,0x33,0x44,0x87,0xC0,0x68,0xB6,0xB7,0x26,0x99,0xC7}, "Windows/basic data"},
    {{0xA4,0xBB,0x94,0xDE,0xD1,0x06,0x40,0x4D,0xA1,0x6A,0xBF,0xD5,0x01,0x79,0xD6,0xAC}, "Windows recovery"},
    {{0xAF,0x3D,0xC6,0x0F,0x83,0x84,0x72,0x47,0x8E,0x79,0x3D,0x69,0xD8,0x47,0x7D,0xE4}, "Linux filesystem"},
    {{0x6D,0xFD,0x57,0x06,0xAB,0xA4,0xC4,0x43,0x84,0xE5,0x09,0x33,0xC8,0x4B,0x4F,0x4F}, "Linux swap"},
    {{0xD2,0xE5,0x19,0x2B,0x8F,0x43,0x91,0x40,0xBC,0xD7,0x4E,0xAB,0x68,0x2C,0x68,0x5D}, "DerpFS"},
};

static void add_volume(int disk_no, int part_no, uint64_t start, uint64_t sectors, const char *type)
{
    struct disk *d = disks[disk_no];
    if (volume_count >= MAX_VOLUMES || !start || !sectors ||
        start >= d->sectors || sectors > d->sectors - start)
        return;
    struct volume *v = &volumes[volume_count++];
    v->disk = d;
    v->disk_no = disk_no;
    v->part_no = part_no;
    v->start = start;
    v->sectors = sectors;
    v->type = type;
}

static void scan_gpt(int disk_no)
{
    struct disk *d = disks[disk_no];
    uint8_t sector[SECTOR_SIZE];

    if (d->read(d, 1, 1, sector) || !same(sector, (const uint8_t *)"EFI PART", 8))
        return;
    uint64_t table = le64(sector + 72);
    uint32_t count = le32(sector + 80), size = le32(sector + 84);
    if (size < 128 || size > SECTOR_SIZE || SECTOR_SIZE % size || count > 1024)
        return;

    uint32_t per_sector = SECTOR_SIZE / size;
    for (uint32_t i = 0; i < count; i++) {
        if (i % per_sector == 0 && d->read(d, table + i / per_sector, 1, sector))
            return;
        const uint8_t *e = sector + (i % per_sector) * size;
        static const uint8_t zero[16] = { 0 };
        if (same(e, zero, 16))
            continue;
        const char *type = "unknown";
        for (size_t t = 0; t < sizeof(gpt_types) / sizeof(gpt_types[0]); t++)
            if (same(e, gpt_types[t].guid, 16))
                type = gpt_types[t].name;
        uint64_t first = le64(e + 32), last = le64(e + 40);
        if (last >= first)
            add_volume(disk_no, (int)i + 1, first, last - first + 1, type);
    }
}

static const char *mbr_type(uint8_t t)
{
    switch (t) {
    case 0x01: case 0x04: case 0x06: case 0x0E: return "FAT16";
    case 0x0B: case 0x0C: return "FAT32";
    case 0x07: return "NTFS/exFAT";
    case 0x82: return "Linux swap";
    case 0x83: return "Linux filesystem";
    default: return "unknown";
    }
}

void disk_scan_partitions(void)
{
    uint8_t mbr[SECTOR_SIZE];
    volume_count = 0;
    for (int n = 0; n < disk_count; n++) {
        struct disk *d = disks[n];
        if (d->read(d, 0, 1, mbr) || mbr[510] != 0x55 || mbr[511] != 0xAA)
            continue;
        int gpt = 0;
        for (int i = 0; i < 4; i++)
            if (mbr[446 + i * 16 + 4] == 0xEE)
                gpt = 1;
        if (gpt) {
            scan_gpt(n);
            continue;
        }
        for (int i = 0; i < 4; i++) { /* primary partitions only */
            const uint8_t *e = mbr + 446 + i * 16;
            if (e[4] && (e[0] == 0 || e[0] == 0x80))
                add_volume(n, i + 1, le32(e + 8), le32(e + 12), mbr_type(e[4]));
        }
    }
}

void disk_list(void)
{
    if (!disk_count)
        kprintf("no disks found (only SATA/AHCI is supported so far)\n");
    for (int n = 0; n < disk_count; n++) {
        kprintf("d%u  %u MiB\n", (uint64_t)n, disks[n]->sectors / 2048);
        for (int i = 0; i < volume_count; i++) {
            struct volume *v = &volumes[i];
            if (v->disk_no == n)
                kprintf("  d%up%u  %u MiB  %s\n", (uint64_t)n, (uint64_t)v->part_no,
                        v->sectors / 2048, v->type);
        }
    }
}

struct volume *volume_find(const char *name)
{
    unsigned disk_no = 0, part_no = 0;
    if (*name++ != 'd' || *name < '0' || *name > '9')
        return NULL;
    while (*name >= '0' && *name <= '9')
        disk_no = disk_no * 10 + (unsigned)(*name++ - '0');
    if (*name++ != 'p' || *name < '0' || *name > '9')
        return NULL;
    while (*name >= '0' && *name <= '9')
        part_no = part_no * 10 + (unsigned)(*name++ - '0');
    if (*name)
        return NULL;
    for (int i = 0; i < volume_count; i++)
        if (volumes[i].disk_no == (int)disk_no && volumes[i].part_no == (int)part_no)
            return &volumes[i];
    return NULL;
}
