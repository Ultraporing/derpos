#include "kernel.h"

/* The compiler may emit calls to these even without a C runtime. */
#pragma function(memset, memcpy, strcmp)

void *memset(void *dst, int value, size_t n)
{
    __stosb((unsigned char *)dst, (unsigned char)value, n);
    return dst;
}

void *memcpy(void *dst, const void *src, size_t n)
{
    __movsb((unsigned char *)dst, (const unsigned char *)src, n);
    return dst;
}

int strcmp(const char *a, const char *b)
{
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return (unsigned char)*a - (unsigned char)*b;
}
