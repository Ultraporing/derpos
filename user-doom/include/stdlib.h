#pragma once
#include <stddef.h>
void *malloc(size_t n);
void *realloc(void *p, size_t n);
void free(void *p);
int atoi(const char *s);
int abs(int v);
long labs(long v);
char *getenv(const char *name);
__declspec(noreturn) void exit(int code);
#define alloca __builtin_alloca
