// printf: %s %c %d %i %u %x %X %p %% with '-', '0', width and precision.
#include <stdio.h>
#include <string.h>
#include <unistd.h>

typedef struct {
    char *to;
    size_t room, n;
} Out;

static void put(Out *o, char c) {
    if (o->n < o->room)
        o->to[o->n] = c;
    o->n++;
}

static void format(Out *o, const char *f, va_list a) {
    for (; *f; f++) {
        if (*f != '%') {
            put(o, *f);
            continue;
        }
        int left = 0, zero = 0, width = 0, precision = -1, wide = 0;
        for (f++; *f == '-' || *f == '0'; f++)
            *f == '-' ? (left = 1) : (zero = 1);
        for (; *f >= '0' && *f <= '9'; f++)
            width = width * 10 + *f - '0';
        if (*f == '.')
            for (precision = 0, f++; *f >= '0' && *f <= '9'; f++)
                precision = precision * 10 + *f - '0';
        for (; *f == 'l' || *f == 'z'; f++)
            wide += *f == 'z' ? 2 : 1;
        char digits[32];
        const char *text = digits;
        int length = 0, negative = 0;
        if (*f == 's') {
            text = va_arg(a, const char *);
            if (!text)
                text = "(null)";
            while ((precision < 0 || length < precision) && text[length])
                length++;
            zero = 0;
        } else if (*f == 'c') {
            digits[length++] = (char)va_arg(a, int);
        } else if (*f == 'd' || *f == 'i' || *f == 'u' || *f == 'x' || *f == 'X' || *f == 'p') {
            unsigned base = *f == 'x' || *f == 'X' || *f == 'p' ? 16 : 10;
            unsigned long long v;
            if (*f == 'p' || wide > 1) {
                v = va_arg(a, unsigned long long);
            } else if (*f == 'd' || *f == 'i') {
                long long s = va_arg(a, int);
                negative = s < 0;
                v = (unsigned long long)(negative ? -s : s);
            } else {
                v = va_arg(a, unsigned);
            }
            char reversed[24];
            int n = 0;
            do
                reversed[n++] = (*f == 'X' ? "0123456789ABCDEF" : "0123456789abcdef")[v % base];
            while (v /= base);
            if (negative)
                digits[length++] = '-';
            for (int i = n; i < precision && length < 8; i++)
                digits[length++] = '0';
            while (n)
                digits[length++] = reversed[--n];
        } else {
            digits[length++] = *f;
        }
        int pad = width - length;
        if (negative && zero && !left) {
            put(o, '-');
            text++;
            length--;
        }
        while (!left && pad > 0)
            put(o, zero ? '0' : ' '), pad--;
        for (int i = 0; i < length; i++)
            put(o, text[i]);
        while (pad-- > 0)
            put(o, ' ');
    }
}

int vsprintf(char *to, const char *f, va_list a) {
    Out o = {to, (size_t)-1, 0};
    format(&o, f, a);
    to[o.n] = 0;
    return (int)o.n;
}

int vfprintf(FILE *s, const char *f, va_list a) {
    char line[1024];
    Out o = {line, sizeof line, 0};
    format(&o, f, a);
    size_t n = o.n < sizeof line ? o.n : sizeof line;
    fwrite(line, 1, n, s);
    return (int)n;
}

int vprintf(const char *f, va_list a) { return vfprintf(stdout, f, a); }

#define VARIADIC(call)            \
    va_list a;                    \
    va_start(a, f);               \
    int n = call;                 \
    va_end(a);                    \
    return n

int printf(const char *f, ...) { VARIADIC(vprintf(f, a)); }
int fprintf(FILE *s, const char *f, ...) { VARIADIC(vfprintf(s, f, a)); }
int sprintf(char *to, const char *f, ...) { VARIADIC(vsprintf(to, f, a)); }
int puts(const char *s) { return printf("%s\n", s); }
int putchar(int c) { return printf("%c", c); }
int getchar(void) { return '\n'; }

// Doom reads numbers only: " 0x%x", " 0%o", " %d" and the like
int sscanf(const char *s, const char *f, ...) {
    va_list a;
    va_start(a, f);
    int *out = va_arg(a, int *);
    va_end(a);
    int base = 10;
    if (strncmp(f, " 0x", 3) == 0 || strncmp(f, " 0X", 3) == 0) {
        if (s[0] != ' ' && s[0] != '0')
            return 0;
        while (*s == ' ')
            s++;
        if (s[0] != '0' || (s[1] != f[2]))
            return 0;
        s += 2, base = 16;
    } else if (strncmp(f, " 0%", 3) == 0) {
        while (*s == ' ')
            s++;
        if (*s++ != '0')
            return 0;
        base = 8;
    }
    while (*s == ' ')
        s++;
    int negative = *s == '-';
    s += negative;
    unsigned v = 0;
    int digits = 0;
    for (;; s++, digits++) {
        int d = *s >= '0' && *s <= '9' ? *s - '0' : (*s | 32) >= 'a' && (*s | 32) <= 'f' ? (*s | 32) - 'a' + 10 : 99;
        if (d >= base)
            break;
        v = v * (unsigned)base + (unsigned)d;
    }
    if (!digits)
        return 0;
    *out = negative ? -(int)v : (int)v;
    return 1;
}

// only the settings file is read this way: it is not read, the defaults stay
int fscanf(FILE *s, const char *f, ...) {
    (void)s;
    (void)f;
    return EOF;
}
