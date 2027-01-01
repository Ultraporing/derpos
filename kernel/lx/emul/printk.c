// printk with the formats drivers use most: %d %i %u %x %X %c %s %p %pM and %%, with flags 0 and -, width and l/ll/z.
#include <linux/printk.h>
#include <linux/stdarg.h>
#include <linux/device.h>
#include <linux/netdevice.h>
#include <linux/net.h>
#include <linux/slab.h>
#include <linux/string.h>
#include "derp.h"

// the text goes into `text` as far as there is room; `length` counts all of it
struct line {
	char *text;
	size_t room, length;
};

static void put(struct line *line, char c)
{
	if (line->length < line->room)
		line->text[line->length] = c;
	line->length++;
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
		int width = 0, longs = 0, precision = -1;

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
		if (*f == '.') {
			precision = 0;
			if (*++f == '*') {
				precision = va_arg(args, int);
				f++;
			}
			for (; *f >= '0' && *f <= '9'; f++)
				precision = precision * 10 + *f - '0';
			// of a number: at least that many digits
			if (*f != 's' && precision > width) {
				width = precision;
				fill = '0';
			}
		}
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
			while ((precision < 0 || length < precision) && text[length])
				length++;
			field(line, text, length, width, left, ' ');
			break;
		}
		case 'p':
			if (f[1] == 'V') { // struct va_format: a format with its arguments (DRM's messages)
				struct va_format *inner = va_arg(args, struct va_format *);
				va_list copy;

				va_copy(copy, *inner->va);
				format(line, inner->fmt, copy);
				va_end(copy);
				f++;
				break;
			}
			if (f[1] == 'M') {
				const unsigned char *mac = va_arg(args, const unsigned char *);
				int i;

				for (i = 0; i < 6; i++) {
					if (i)
						put(line, ':');
					number(line, mac[i], 16, false, false, 2, false, '0');
				}
				f++;
				break;
			}
			// other %pX extensions are not understood: the address is printed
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

int vsnprintf(char *to, size_t room, const char *text, va_list args)
{
	struct line line = { .text = to };

	if (room > INT_MAX) // a length that went below zero: nothing is written, as in Linux
		room = 0;
	line.room = room ? room - 1 : 0;
	format(&line, text, args);
	if (room)
		to[line.length < line.room ? line.length : line.room] = 0;
	return line.length;
}

int snprintf(char *to, size_t room, const char *text, ...)
{
	va_list args;
	int length;

	va_start(args, text);
	length = vsnprintf(to, room, text, args);
	va_end(args);
	return length;
}

int sprintf(char *to, const char *text, ...)
{
	va_list args;
	int length;

	va_start(args, text);
	length = vsnprintf(to, INT_MAX, text, args);
	va_end(args);
	return length;
}

int scnprintf(char *to, size_t room, const char *text, ...)
{
	va_list args;
	size_t length;

	va_start(args, text);
	length = vsnprintf(to, room, text, args);
	va_end(args);
	if (!room || room > INT_MAX)
		return 0;
	return length < room - 1 ? length : room - 1;
}

void ethtool_sprintf(u8 **data, const char *text, ...)
{
}

static void prefixed(struct line *line, const char *who, const char *text, va_list args)
{
	if (who) {
		field(line, who, strlen(who), 0, false, ' ');
		put(line, ':');
		put(line, ' ');
	}
	format(line, text, args);
}

// one message for the log, "who: " in front if given; a long one is formatted a second time into memory of its size
static int say(const char *who, const char *text, va_list args)
{
	char own[256], *longer = NULL;
	struct line line = { .text = own, .room = sizeof(own) };
	size_t length, skip;
	va_list again;

	va_copy(again, args);
	prefixed(&line, who, text, args);
	if (line.length > line.room) {
		longer = kmalloc(line.length, GFP_ATOMIC);
		if (longer) {
			line = (struct line){ .text = longer, .room = line.length };
			prefixed(&line, who, text, again);
		}
	}
	va_end(again);
	length = line.length < line.room ? line.length : line.room;
	if (length && line.text[length - 1] == '\n')
		length--;
	// a level given as an argument ("%sNVLink") is only here now
	for (skip = 0; skip + 1 < length && line.text[skip] == KERN_SOH_ASCII; skip += 2)
		;
	dk_log(line.text + skip, length - skip);
	kfree(longer);
	return length;
}

int _printk(const char *text, ...)
{
	va_list args;
	int length;

	// the level, "\001" and one character
	while (text[0] == KERN_SOH_ASCII && text[1])
		text += 2;
	va_start(args, text);
	length = say(NULL, text, args);
	va_end(args);
	return length;
}

#define SAYS(name, type, who)                        \
	void name(const type *of, const char *text, ...) \
	{                                                \
		va_list args;                            \
							 \
		va_start(args, text);                    \
		say(who, text, args);                    \
		va_end(args);                            \
	}

SAYS(_dev_err, struct device, dev_driver_string(of))
SAYS(_dev_warn, struct device, dev_driver_string(of))
SAYS(_dev_emerg, struct device, dev_driver_string(of))
SAYS(_dev_info, struct device, dev_driver_string(of))
SAYS(_dev_notice, struct device, dev_driver_string(of))
SAYS(netdev_err, struct net_device, of->name)
SAYS(netdev_warn, struct net_device, of->name)
SAYS(netdev_info, struct net_device, of->name)

const char *dev_driver_string(const struct device *dev)
{
	return dev->driver ? dev->driver->name : "device";
}

void __warn_printk(const char *text, ...)
{
	va_list args;

	va_start(args, text);
	say("warning", text, args);
	va_end(args);
}

void print_hex_dump(const char *level, const char *prefix, int type, int row, int group, const void *data,
		    size_t length, bool ascii)
{
}

int net_ratelimit(void)
{
	return 1;
}

void netdev_printk(const char *level, const struct net_device *dev, const char *text, ...)
{
	va_list args;

	va_start(args, text);
	say(dev->name, text, args);
	va_end(args);
}
SAYS(netdev_notice, struct net_device, of->name)

SAYS(netdev_emerg, struct net_device, of->name)
SAYS(netdev_alert, struct net_device, of->name)
SAYS(netdev_crit, struct net_device, of->name)

char *kvasprintf(gfp_t flags, const char *text, va_list args)
{
	va_list again;
	int length;
	char *copy;

	va_copy(again, args);
	length = vsnprintf(NULL, 0, text, again);
	va_end(again);
	copy = kmalloc(length + 1, flags);
	if (copy)
		vsnprintf(copy, length + 1, text, args);
	return copy;
}

char *kasprintf(gfp_t flags, const char *text, ...)
{
	va_list args;
	char *copy;

	va_start(args, text);
	copy = kvasprintf(flags, text, args);
	va_end(args);
	return copy;
}

char *devm_kasprintf(struct device *dev, gfp_t flags, const char *text, ...)
{
	va_list args;
	char *copy;

	va_start(args, text);
	copy = kvasprintf(flags, text, args);
	va_end(args);
	return copy;
}

void _dev_printk(const char *level, const struct device *dev, const char *text, ...)
{
	va_list args;

	va_start(args, text);
	say(dev_driver_string(dev), text, args);
	va_end(args);
}
