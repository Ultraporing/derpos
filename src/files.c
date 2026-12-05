/* Shell commands for disks and files, and the current directory. */
#include "storage.h"

static char cwd[256] = "/";
static const struct filesystem *mounted;
static const struct filesystem *const drivers[] = { &derpfs_fs, &fat32_fs, &ext4_fs, &ntfs_fs };

static size_t length(const char *s)
{
    size_t n = 0;
    while (s[n])
        n++;
    return n;
}

/* Joins cwd and path and resolves "." and "..". Returns 0 if too long. */
static int absolute(const char *path, char out[256])
{
    char joined[512];
    size_t n = 0, o = 0;
    if (*path != '/') {
        n = length(cwd);
        memcpy(joined, cwd, n);
        joined[n++] = '/';
    }
    if (n + length(path) >= sizeof(joined))
        return 0;
    memcpy(joined + n, path, length(path) + 1);

    for (const char *p = joined; *p;) {
        while (*p == '/')
            p++;
        size_t len = 0;
        while (p[len] && p[len] != '/')
            len++;
        if (len == 2 && p[0] == '.' && p[1] == '.') {
            while (o && out[--o] != '/')
                ;
        } else if (len && !(len == 1 && p[0] == '.')) {
            if (o + len + 2 > 256)
                return 0;
            out[o++] = '/';
            memcpy(out + o, p, len);
            o += len;
        }
        p += len;
    }
    if (!o)
        out[o++] = '/';
    out[o] = 0;
    return 1;
}

/* Cuts the next word, or a "quoted string", off *rest. */
static char *word(char **rest)
{
    char *start = *rest;
    while (*start == ' ')
        start++;
    char stop = ' ';
    if (*start == '"') { /* "names with spaces" */
        stop = '"';
        start++;
    }
    char *end = start;
    while (*end && *end != stop)
        end++;
    if (*end)
        *end++ = 0;
    *rest = end;
    return start;
}

#define NEED_MOUNT if (!mounted) return "nothing mounted"
static const char *fs_check_dir(const char *p) { NEED_MOUNT; return mounted->check_dir(p); }
static const char *fs_list(const char *p) { NEED_MOUNT; return mounted->list(p); }
static const char *fs_read_file(const char *p, uint8_t **d, uint32_t *n)
{
    NEED_MOUNT;
    return mounted->read_file(p, d, n);
}
static const char *fs_write_file(const char *p, const void *d, uint32_t n)
{
    NEED_MOUNT;
    return mounted->write_file ? mounted->write_file(p, d, n) : "read-only filesystem";
}
static const char *fs_mkdir(const char *p)
{
    NEED_MOUNT;
    return mounted->mkdir ? mounted->mkdir(p) : "read-only filesystem";
}
static const char *fs_remove(const char *p)
{
    NEED_MOUNT;
    return mounted->remove ? mounted->remove(p) : "read-only filesystem";
}

static void report(const char *err)
{
    if (err)
        kprintf("error: %s\n", err);
}

int files_command(const char *cmd, char *args)
{
    char path[256], other[256];
    uint8_t *data;
    uint32_t size;
    const char *err = NULL;

    if (!strcmp(cmd, "lspci")) {
        pci_list();
    } else if (!strcmp(cmd, "lsblk")) {
        disk_list();
    } else if (!strcmp(cmd, "mount")) {
        char *name = word(&args), *flag = word(&args);
        struct volume *v = volume_find(name);
        if (!v || (*flag && strcmp(flag, "-w"))) {
            kprintf("usage: mount <volume from lsblk> [-w]\n");
        } else {
            if (mounted)
                mounted->unmount();
            mounted = NULL;
            memcpy(cwd, "/", 2);
            err = "no supported filesystem (DerpFS, FAT32, ext4, NTFS)";
            for (size_t i = 0; i < sizeof(drivers) / sizeof(drivers[0]) && err; i++) {
                const char *e = drivers[i]->mount(v, *flag != 0);
                if (!e) {
                    mounted = drivers[i];
                    err = NULL;
                } else if (strcmp(e, "not recognized")) {
                    err = e; /* recognized, but could not mount */
                    kprintf("%s: ", drivers[i]->name);
                }
            }
            report(err);
            if (!err)
                kprintf("mounted %s (%s) %s\n", name, mounted->name,
                        *flag ? "read-write" : "read-only");
        }
    } else if (!strcmp(cmd, "mkfs")) {
        char *name = word(&args), *flag = word(&args);
        struct volume *v = volume_find(name);
        int force = !strcmp(flag, "--force");
        if (!v || (*flag && !force)) {
            kprintf("usage: mkfs <volume from lsblk> [--force]\n");
            return 1;
        }
        if (mounted) { /* probing below reuses the drivers' state */
            mounted->unmount();
            mounted = NULL;
            memcpy(cwd, "/", 2);
            kprintf("unmounted the current volume\n");
        }
        const char *found = NULL;
        for (size_t i = 0; i < sizeof(drivers) / sizeof(drivers[0]) && !found; i++) {
            if (!drivers[i]->mount(v, 0))
                found = drivers[i]->name;
            drivers[i]->unmount();
        }
        kprintf("%s: %u MiB, partition type %s, %s%s\n", name, v->sectors / 2048, v->type,
                found ? "contains " : "no filesystem recognized", found ? found : "");
        /* Only a partition typed DerpFS that holds no filesystem may be
           formatted without --force. */
        if (!force && (strcmp(v->type, "DerpFS") || found)) {
            kprintf("refusing: this would destroy all data on %s. Use: mkfs %s --force\n", name, name);
            return 1;
        }
        kprintf("erasing %s and creating DerpFS...\n", name);
        report(err = derpfs_format(v));
        if (!err)
            kprintf("done. mount %s -w\n", name);
    } else if (!strcmp(cmd, "umount")) {
        if (mounted)
            mounted->unmount();
        mounted = NULL;
        memcpy(cwd, "/", 2);
    } else if (!strcmp(cmd, "pwd")) {
        kprintf("%s\n", cwd);
    } else if (!strcmp(cmd, "cd")) {
        if (!absolute(word(&args), path))
            kprintf("path too long\n");
        else if ((err = fs_check_dir(path)) != NULL)
            report(err);
        else
            memcpy(cwd, path, length(path) + 1);
    } else if (!strcmp(cmd, "ls")) {
        char *a = word(&args);
        if (absolute(*a ? a : ".", path))
            report(fs_list(path));
    } else if (!strcmp(cmd, "sum")) { /* size and byte sum, to compare with the host */
        if (absolute(word(&args), path) && !(err = fs_read_file(path, &data, &size))) {
            uint32_t sum = 0;
            for (uint32_t i = 0; i < size; i++)
                sum += data[i];
            kprintf("%u bytes, sum %u\n", (uint64_t)size, (uint64_t)sum);
            kfree(data);
        } else {
            report(err ? err : "path too long");
        }
    } else if (!strcmp(cmd, "cat")) {
        if (!absolute(word(&args), path))
            return 1;
        if ((err = fs_read_file(path, &data, &size)) != NULL) {
            report(err);
        } else {
            for (uint32_t i = 0; i < size; i++)
                if (data[i] == '\n' || data[i] >= 32)
                    console_putc((char)data[i]);
            if (size && data[size - 1] != '\n')
                console_putc('\n');
            kfree(data);
        }
    } else if (!strcmp(cmd, "write")) {
        char *name = word(&args);
        if (!*name || !absolute(name, path)) {
            kprintf("usage: write <file> <text>\n");
        } else {
            size_t n = length(args);
            args[n] = '\n'; /* the line buffer has room: see shell_run */
            report(fs_write_file(path, args, (uint32_t)n + 1));
        }
    } else if (!strcmp(cmd, "cp")) {
        char *from = word(&args), *to = word(&args);
        if (!*from || !*to || !absolute(from, path) || !absolute(to, other)) {
            kprintf("usage: cp <from> <to>\n");
        } else if ((err = fs_read_file(path, &data, &size)) != NULL) {
            report(err);
        } else {
            report(fs_write_file(other, data, size));
            kfree(data);
        }
    } else if (!strcmp(cmd, "mkdir")) {
        if (absolute(word(&args), path))
            report(fs_mkdir(path));
    } else if (!strcmp(cmd, "rm")) {
        if (absolute(word(&args), path))
            report(fs_remove(path));
    } else {
        return 0;
    }
    return 1;
}
