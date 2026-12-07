#pragma once
#include <stddef.h>
#define R_OK 4
int open(const char *path, int flags, ...);
int close(int fd);
int read(int fd, void *p, size_t n);
int write(int fd, const void *p, size_t n);
long lseek(int fd, long at, int whence);
int access(const char *path, int mode);
int usleep(unsigned microseconds);
