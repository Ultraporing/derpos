#pragma once
struct stat { long st_size; };
int fstat(int fd, struct stat *s);
int mkdir(const char *path, ...);
