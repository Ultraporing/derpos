// Files, printing and the heap over the Windows functions: just what Doom uses.
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#include "win.h"

#define MAXFILES 16
struct file {
    HANDLE handle;
    int used, end;
};
// 0, 1, 2 are the standard streams; file descriptors and FILE share the table
static struct file files[MAXFILES] = {{0, 1, 0}, {0, 1, 0}, {0, 1, 0}};
FILE *const stdin = &files[0], *const stdout = &files[1], *const stderr = &files[2];

static HANDLE handle_of(const struct file *f) {
    int n = (int)(f - files);
    return n < 3 ? GetStdHandle((DWORD)(-10 - n)) : f->handle;
}

int open(const char *path, int flags, ...) {
    for (int n = 3; n < MAXFILES; n++) {
        if (files[n].used)
            continue;
        int writing = (flags & 3) != O_RDONLY;
        DWORD how = flags & O_TRUNC ? 2 : flags & O_CREAT ? 4 : 3; // create always, open always, open existing
        HANDLE h = CreateFileA(path, writing ? 0xC0000000u : 0x80000000u, 1, 0, how, 0x80, 0);
        if (h == (HANDLE)-1)
            return -1;
        files[n] = (struct file){h, 1, 0};
        return n;
    }
    return -1;
}

int close(int fd) {
    if (fd < 3 || fd >= MAXFILES || !files[fd].used)
        return -1;
    CloseHandle(files[fd].handle);
    files[fd].used = 0;
    return 0;
}

int read(int fd, void *p, size_t n) {
    DWORD done = 0;
    if (fd < 0 || fd >= MAXFILES || !files[fd].used || !ReadFile(handle_of(&files[fd]), p, (DWORD)n, &done, 0))
        return -1;
    if (done < n)
        files[fd].end = 1;
    return (int)done;
}

int write(int fd, const void *p, size_t n) {
    DWORD done = 0;
    if (fd < 0 || fd >= MAXFILES || !files[fd].used || !WriteFile(handle_of(&files[fd]), p, (DWORD)n, &done, 0))
        return -1;
    return (int)done;
}

long lseek(int fd, long at, int whence) {
    if (fd < 3 || fd >= MAXFILES || !files[fd].used)
        return -1;
    files[fd].end = 0;
    return (long)(int)SetFilePointer(files[fd].handle, at, 0, (DWORD)whence);
}

int access(const char *path, int mode) {
    (void)mode;
    int fd = open(path, O_RDONLY);
    if (fd < 0)
        return -1;
    close(fd);
    return 0;
}

int fstat(int fd, struct stat *s) {
    if (fd < 3 || fd >= MAXFILES || !files[fd].used)
        return -1;
    s->st_size = (long)GetFileSize(files[fd].handle, 0);
    return 0;
}

int mkdir(const char *path, ...) {
    (void)path;
    return -1;
}

FILE *fopen(const char *path, const char *mode) {
    int fd = open(path, mode[0] == 'r' ? O_RDONLY : O_WRONLY | O_CREAT | O_TRUNC);
    return fd < 0 ? 0 : &files[fd];
}

int fclose(FILE *s) { return close((int)(s - files)); }
size_t fread(void *p, size_t size, size_t n, FILE *s) {
    int done = read((int)(s - files), p, size * n);
    return done <= 0 || !size ? 0 : (size_t)done / size;
}
size_t fwrite(const void *p, size_t size, size_t n, FILE *s) {
    int done = write((int)(s - files), p, size * n);
    return done <= 0 || !size ? 0 : (size_t)done / size;
}
int fseek(FILE *s, long at, int whence) { return lseek((int)(s - files), at, whence) < 0 ? -1 : 0; }
long ftell(FILE *s) { return lseek((int)(s - files), 0, SEEK_CUR); }
int feof(FILE *s) { return s->end; }
int fflush(FILE *s) {
    (void)s;
    return 0;
}
void setbuf(FILE *s, char *buffer) {
    (void)s;
    (void)buffer;
}

void *malloc(size_t n) { return HeapAlloc(GetProcessHeap(), 0, n); }
void *realloc(void *p, size_t n) { return p ? HeapReAlloc(GetProcessHeap(), 0, p, n) : malloc(n); }
void free(void *p) {
    if (p)
        HeapFree(GetProcessHeap(), 0, p);
}

char *getenv(const char *name) {
    static char here[] = ".";
    return strcmp(name, "HOME") ? 0 : here;
}
