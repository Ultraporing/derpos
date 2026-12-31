// Small library functions of Linux that the drivers import and the layer did not have yet. The bigger ones are Linux's
// own files (lx_*.c).
#include <linux/bitmap.h>
#include <linux/ctype.h>
#include <linux/kernel.h>
#include <linux/kstrtox.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <linux/moduleparam.h>
#include <linux/sprintf.h>
#include <linux/string.h>
#include <linux/string_helpers.h>

int kstrtoll(const char *text, unsigned int base, long long *result)
{
	unsigned long long value;
	bool negative = *text == '-';
	int error = kstrtoull(text + negative, base, &value);

	if (error)
		return error;
	if (value > (unsigned long long)LLONG_MAX + negative)
		return -ERANGE;
	*result = negative ? -value : value;
	return 0;
}

int kstrtoint(const char *text, unsigned int base, int *result)
{
	long long value;
	int error = kstrtoll(text, base, &value);

	if (error)
		return error;
	if (value != (int)value)
		return -ERANGE;
	*result = value;
	return 0;
}

char *strnstr(const char *text, const char *wanted, size_t length)
{
	size_t size = strlen(wanted);

	if (!size)
		return (char *)text;
	for (; length >= size && *text; text++, length--)
		if (!strncmp(text, wanted, size))
			return (char *)text;
	return NULL;
}

char *skip_spaces(const char *text)
{
	while (isspace(*text))
		text++;
	return (char *)text;
}

int vscnprintf(char *to, size_t size, const char *format, va_list args)
{
	int length;

	if (!size)
		return 0;
	length = vsnprintf(to, size, format, args);
	return min_t(int, length, size - 1);
}

void __bitmap_complement(unsigned long *to, const unsigned long *from, unsigned int bits)
{
	unsigned int i;

	for (i = 0; i < BITS_TO_LONGS(bits); i++)
		to[i] = ~from[i];
}

void bitmap_to_arr32(u32 *to, const unsigned long *from, unsigned int bits)
{
	unsigned int i, words = DIV_ROUND_UP(bits, 32);

	for (i = 0; i < words; i++)
		to[i] = from[i / 2] >> (32 * (i & 1));
	if (bits % 32)
		to[words - 1] &= (1U << (bits % 32)) - 1;
}

const char *kvasprintf_const(gfp_t flags, const char *format, va_list args)
{
	return kvasprintf(flags, format, args);
}

char *strreplace(char *text, char old, char new)
{
	char *at = text;

	for (; *at; at++)
		if (*at == old)
			*at = new;
	return text;
}

// the report of a problem is its message; there is no stack trace
void dump_stack_lvl(const char *level)
{
}

// memory of kmalloc and vmalloc is one heap here
void *kvrealloc_node_align_noprof(const void *old, size_t size, unsigned long align, gfp_t flags, int node)
{
	return krealloc_node_align_noprof(old, size, align, flags, node);
}

// module parameters keep their defaults: nothing sets them
const struct kernel_param_ops param_ops_bint = {};
const struct kernel_param_ops param_ops_hexint = {};
const struct kernel_param_ops param_ops_string = {};
const struct kernel_param_ops param_ops_ullong = {};
