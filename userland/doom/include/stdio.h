#pragma once
#include <stdarg.h>
#include <stddef.h>
typedef struct file FILE;
#define EOF (-1)
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
extern FILE *const stdin, *const stdout, *const stderr;
int printf(const char *f, ...);
int fprintf(FILE *s, const char *f, ...);
int sprintf(char *o, const char *f, ...);
int vsprintf(char *o, const char *f, va_list a);
int vprintf(const char *f, va_list a);
int vfprintf(FILE *s, const char *f, va_list a);
int sscanf(const char *s, const char *f, ...);
int fscanf(FILE *s, const char *f, ...);
FILE *fopen(const char *path, const char *mode);
int fclose(FILE *s);
size_t fread(void *p, size_t size, size_t n, FILE *s);
size_t fwrite(const void *p, size_t size, size_t n, FILE *s);
int fseek(FILE *s, long at, int whence);
long ftell(FILE *s);
int feof(FILE *s);
int fflush(FILE *s);
void setbuf(FILE *s, char *buffer);
int puts(const char *s);
int putchar(int c);
int getchar(void);
