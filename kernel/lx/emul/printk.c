// printk with the formats drivers use most: %d %i %u %x %X %c %s %p and %%, with flags 0 and -, width and l/ll/z.
#include <linux/printk.h>
#include <linux/stdarg.h>
#include "derp.h"

struct line {
	char text[256];
	unsigned int length;
};

static void put(struct line *line, char c)
{
	if (line->length < sizeof(line->text))
		line->text[line->length++] = c;
}

static void field(struct line *line, const char *text, int length, int width, bool left, char fill)
{
	int pad = width - length;

	while (!left && pad-- > 0)
		put(line, fill);
	while (length--)
		put(line, *text++);
	while (left && pad-- > 0)
		put(line, ' ');
}

static void number(struct line *line, unsigned long long value, unsigned int base, bool upper, bool negative,
		   int width, bool left, char fill)
{
	const char *digits = upper ? "0123456789ABCDEF" : "0123456789abcdef";
	char text[24];
	int at = sizeof(text);

	do {
		text[--at] = digits[value % base];
		value /= base;
	} while (value);
	if (negative)
		text[--at] = '-';
	field(line, text + at, sizeof(text) - at, width, left, fill);
}

static void format(struct line *line, const char *f, va_list args)
{
	for (; *f; f++) {
		bool left = false;
		char fill = ' ';
		int width = 0, longs = 0;

		if (*f != '%') {
			put(line, *f);
			continue;
		}
		for (f++; *f == '0' || *f == '-' || *f == '#' || *f == ' ' || *f == '+'; f++) {
			left |= *f == '-';
			if (*f == '0')
				fill = '0';
		}
		if (*f == '*') {
			width = va_arg(args, int);
			f++;
		}
		for (; *f >= '0' && *f <= '9'; f++)
			width = width * 10 + *f - '0';
		for (; *f == 'l' || *f == 'z' || *f == 'h'; f++)
			longs += *f != 'h';
		switch (*f) {
		case 'd':
		case 'i': {
			long long value = longs ? va_arg(args, long long) : va_arg(args, int);

			number(line, value < 0 ? -(unsigned long long)value : value, 10, false, value < 0, width, left,
			       fill);
			break;
		}
		case 'u':
		case 'x':
		case 'X': {
			unsigned long long value = longs ? va_arg(args, unsigned long long) :
							   va_arg(args, unsigned int);

			number(line, value, *f == 'u' ? 10 : 16, *f == 'X', false, width, left, fill);
			break;
		}
		case 'c': {
			char c = va_arg(args, int);

			field(line, &c, 1, width, left, ' ');
			break;
		}
		case 's': {
			const char *text = va_arg(args, const char *);
			int length = 0;

			if (!text)
				text = "(null)";
			while (text[length] && length < 200)
				length++;
			field(line, text, length, width, left, ' ');
			break;
		}
		case 'p':
			// the %pX extensions are not understood: the address is printed
			while (f[1] >= 'A' && f[1] <= 'z' && f[1] != '\\')
				f++;
			number(line, (unsigned long)va_arg(args, void *), 16, false, false, 16, false, '0');
			break;
		case '%':
			put(line, '%');
			break;
		default:
			// an argument of unknown size: the rest cannot be read safely
			put(line, '?');
			return;
		}
	}
}

int _printk(const char *text, ...)
{
	struct line line;
	va_list args;

	line.length = 0;
	// the level, "\001" and one character
	while (text[0] == KERN_SOH_ASCII && text[1])
		text += 2;
	va_start(args, text);
	format(&line, text, args);
	va_end(args);
	if (line.length && line.text[line.length - 1] == '\n')
		line.length--;
	dk_log(line.text, line.length);
	return line.length;
}
