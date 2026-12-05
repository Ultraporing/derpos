#ifndef STORAGE_H
#define STORAGE_H

#include "kernel.h"

#define SECTOR_SIZE 512

/* pci.c */
void pci_list(void);
/* Calls found() for every function with the given class/subclass/prog-if. */
void pci_find(uint32_t class_code, void (*found)(uint32_t address));
uint32_t pci_read(uint32_t address, uint32_t reg);
void pci_write(uint32_t address, uint32_t reg, uint32_t value);

/* disk.c : block devices and partitions */
struct disk {
    uint64_t sectors;
    /* Both return 0 on success. */
    int (*read)(struct disk *d, uint64_t lba, uint32_t count, void *buf);
    int (*write)(struct disk *d, uint64_t lba, uint32_t count, const void *buf);
    void *ctx;
};
struct volume {
    struct disk *disk;
    uint64_t start, sectors;
    int disk_no, part_no;
    const char *type;
};
void disk_register(struct disk *d);
void disk_scan_partitions(void);
void disk_list(void);
struct volume *volume_find(const char *name); /* "d0p1" */

/* ahci.c */
void ahci_init(void);

/* nvme.c */
void nvme_init(void);

/* A filesystem driver. One volume is mounted at a time. Paths given to the
   driver are absolute and normalized: "/" or "/dir/file", no "." or "..".
   Every function returns NULL on success or a short error text.
   Read-only drivers set write_file, mkdir and remove to NULL. */
struct filesystem {
    const char *name;
    /* Must not change anything on disk unless writable is set, and must
       refuse writable mounts it cannot do safely. */
    const char *(*mount)(struct volume *v, int writable);
    void (*unmount)(void);
    /* Prints one line per entry with kprintf: size and name, or <DIR> and name. */
    const char *(*list)(const char *path);
    const char *(*check_dir)(const char *path);
    /* Returns a kmalloc'ed copy of the whole file in *data (caller kfrees it). */
    const char *(*read_file)(const char *path, uint8_t **data, uint32_t *size);
    const char *(*write_file)(const char *path, const void *data, uint32_t size);
    const char *(*mkdir)(const char *path);
    const char *(*remove)(const char *path);
};
extern const struct filesystem derpfs_fs; /* derpfs.c, native, read-write */
/* Formats v as an empty DerpFS (destroys its contents). NULL or an error. */
const char *derpfs_format(struct volume *v);
extern const struct filesystem fat32_fs; /* fat32.c */
extern const struct filesystem ext4_fs;  /* ext4.c, read-only */
extern const struct filesystem ntfs_fs;  /* ntfs.c, read-only */

/* Largest file read_file may return; the heap must hold it. */
#define MAX_FILE (32u * 1024 * 1024)

#endif
