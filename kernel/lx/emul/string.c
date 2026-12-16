// What the compiler and drivers call for blocks of memory.
#include <linux/string.h>
#include <linux/types.h>
#include <linux/errno.h>
#include <linux/refcount.h>
#include <linux/printk.h>

#undef memset
#undef memcpy

void *memset(void *to, int value, size_t length)
{
	void *start = to;

	asm volatile("rep stosb" : "+D"(to), "+c"(length) : "a"(value) : "memory");
	return start;
}

void *memcpy(void *to, const void *from, size_t length)
{
	void *start = to;

	asm volatile("rep movsb" : "+D"(to), "+S"(from), "+c"(length) : : "memory");
	return start;
}

ssize_t sized_strscpy(char *to, const char *from, size_t room)
{
	size_t i;

	if (!room)
		return -E2BIG;
	for (i = 0; i < room - 1 && from[i]; i++)
		to[i] = from[i];
	to[i] = 0;
	return from[i] ? -E2BIG : (ssize_t)i;
}

#undef strchr
char *strchr(const char *text, int c)
{
	for (; *text != (char)c; text++)
		if (!*text)
			return NULL;
	return (char *)text;
}

#undef strrchr
char *strrchr(const char *text, int c)
{
	const char *last = NULL;

	for (;; text++) {
		if (*text == (char)c)
			last = text;
		if (!*text)
			return (char *)last;
	}
}

unsigned long _find_next_bit(const unsigned long *bits, unsigned long count, unsigned long start)
{
	for (; start < count; start++)
		if (bits[start / BITS_PER_LONG] & (1UL << (start % BITS_PER_LONG)))
			return start;
	return count;
}

#undef strlen
size_t strlen(const char *text)
{
	const char *end = text;

	while (*end)
		end++;
	return end - text;
}

void refcount_warn_saturate(refcount_t *count, enum refcount_saturation_type type)
{
	_printk("derp: a reference count went wrong\n");
}

#undef memmove
void *memmove(void *to, const void *from, size_t length)
{
	unsigned char *target = to;
	const unsigned char *source = from;

	if (target <= source)
		return memcpy(to, from, length);
	while (length--)
		target[length] = source[length];
	return to;
}
