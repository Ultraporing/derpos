// Small library functions that Intel's drivers (#321) import. The bigger ones are Linux's own files (lx_*.c).
#include <linux/ctype.h>
#include <linux/export.h>
#include <linux/hex.h>
#include <linux/io-64-nonatomic-lo-hi.h>
#include <linux/kernel.h>
#include <linux/kstrtox.h>
#include <linux/random.h>
#include <linux/rcupdate.h>
#include <linux/refcount.h>
#include <linux/sched.h>
#include <linux/sched/clock.h>
#include <linux/slab.h>
#include <linux/smp.h>
#include <linux/string.h>
#include <linux/spinlock.h>
#include <linux/timekeeping.h>
#include <linux/uaccess.h>
#include "derp.h"

int memcmp(const void *a, const void *b, size_t length)
{
	const u8 *x = a, *y = b;

	for (; length; length--, x++, y++)
		if (*x != *y)
			return *x - *y;
	return 0;
}
EXPORT_SYMBOL(memcmp);

char *strim(char *text)
{
	size_t length = strlen(text);

	while (length && isspace(text[length - 1]))
		text[--length] = 0;
	return skip_spaces(text);
}
EXPORT_SYMBOL(strim);

size_t strspn(const char *text, const char *accept)
{
	const char *at = text;

	while (*at && strchr(accept, *at))
		at++;
	return at - text;
}
EXPORT_SYMBOL(strspn);

size_t strcspn(const char *text, const char *reject)
{
	const char *at = text;

	while (*at && !strchr(reject, *at))
		at++;
	return at - text;
}
EXPORT_SYMBOL(strcspn);

int kstrtou16(const char *text, unsigned int base, u16 *result)
{
	unsigned long long value;
	int error = kstrtoull(text, base, &value);

	if (error)
		return error;
	if (value != (u16)value)
		return -ERANGE;
	*result = value;
	return 0;
}
EXPORT_SYMBOL(kstrtou16);

// the program's text, copied through the checked way
int kstrtoint_from_user(const char __user *from, size_t count, unsigned int base, int *result)
{
	char text[2 + sizeof(int) * 8 + 1];

	count = min(count, sizeof(text) - 1);
	if (_copy_from_user(text, from, count))
		return -EFAULT;
	text[count] = 0;
	return kstrtoint(text, base, result);
}
EXPORT_SYMBOL(kstrtoint_from_user);

u64 __ioread64_lo_hi(const void __iomem *at)
{
	u32 low = readl(at), high = readl(at + 4);

	return (u64)high << 32 | low;
}
EXPORT_SYMBOL(__ioread64_lo_hi);

// the first bit set in either map, at `start` or after it; `size` if there is none
unsigned long _find_next_or_bit(const unsigned long *first, const unsigned long *second, unsigned long size,
				unsigned long start)
{
	unsigned long at;

	for (at = start; at < size; at++)
		if ((first[at / BITS_PER_LONG] | second[at / BITS_PER_LONG]) >> (at % BITS_PER_LONG) & 1)
			break;
	return min(at, size);
}
EXPORT_SYMBOL(_find_next_or_bit);

bool refcount_dec_and_lock(refcount_t *count, spinlock_t *lock)
{
	if (refcount_dec_not_one(count))
		return false;
	spin_lock(lock);
	if (refcount_dec_and_test(count))
		return true;
	spin_unlock(lock);
	return false;
}
EXPORT_SYMBOL(refcount_dec_and_lock);

bool refcount_dec_and_lock_irqsave(refcount_t *count, spinlock_t *lock, unsigned long *flags)
{
	if (refcount_dec_not_one(count))
		return false;
	spin_lock_irqsave(lock, *flags);
	if (refcount_dec_and_test(count))
		return true;
	spin_unlock_irqrestore(lock, *flags);
	return false;
}
EXPORT_SYMBOL(refcount_dec_and_lock_irqsave);

u16 get_random_u16(void)
{
	u16 value;

	get_random_bytes(&value, sizeof(value));
	return value;
}
EXPORT_SYMBOL(get_random_u16);

u64 get_random_u64(void)
{
	u64 value;

	get_random_bytes(&value, sizeof(value));
	return value;
}
EXPORT_SYMBOL(get_random_u64);

// below `ceiling`, every value as likely as the others (Lemire's method, as Linux's)
u32 __get_random_u32_below(u32 ceiling)
{
	u64 product;

	if (!ceiling)
		return get_random_u32();
	do
		product = (u64)get_random_u32() * ceiling;
	while ((u32)product < -ceiling % ceiling);
	return product >> 32;
}
EXPORT_SYMBOL(__get_random_u32_below);

u64 local_clock(void)
{
	return dk_time_us() * NSEC_PER_USEC;
}
EXPORT_SYMBOL(local_clock);

u64 ktime_get_raw_fast_ns(void)
{
	return dk_time_us() * NSEC_PER_USEC;
}
EXPORT_SYMBOL(ktime_get_raw_fast_ns);

// a long loop under a lock lets the others run: the lock is given back meanwhile
int __cond_resched_lock(spinlock_t *lock)
{
	spin_unlock(lock);
	cond_resched();
	spin_lock(lock);
	return 0;
}
EXPORT_SYMBOL(__cond_resched_lock);

// one processor: the function runs here, if the condition names it
void on_each_cpu_cond_mask(smp_cond_func_t condition, smp_call_func_t function, void *info, bool wait,
			   const struct cpumask *mask)
{
	if (cpumask_test_cpu(0, mask) && (!condition || condition(0, info)))
		function(info);
}
EXPORT_SYMBOL(on_each_cpu_cond_mask);

// no reader is inside while a driver sleeps (synchronize_rcu), so a grace period has always ended already
unsigned long get_state_synchronize_rcu(void)
{
	return 0;
}
EXPORT_SYMBOL(get_state_synchronize_rcu);

// what fortified copies call before they stop
void __copy_overflow(int size, unsigned long count)
{
	WARN(1, "Buffer overflow detected (%d < %lu)!\n", size, count);
}
EXPORT_SYMBOL(__copy_overflow);
