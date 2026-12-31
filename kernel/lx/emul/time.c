// Clocks (timers: timer.c).
#include <linux/timer.h>
#include <linux/jiffies.h>
#include <linux/ktime.h>
#include <linux/timecounter.h>
#include <linux/ptp_clock_kernel.h>
#include "derp.h"

// time since DerpOS started, for all clocks
ktime_t ktime_get_with_offset(enum tk_offsets offset)
{
	return ns_to_ktime(dk_time_us() * NSEC_PER_USEC);
}

struct timespec64 ns_to_timespec64(s64 nanoseconds)
{
	struct timespec64 time = { .tv_sec = nanoseconds / NSEC_PER_SEC, .tv_nsec = nanoseconds % NSEC_PER_SEC };

	return time;
}

void ktime_get_clock_ts64(clockid_t clock, struct timespec64 *time)
{
	*time = ns_to_timespec64(dk_time_us() * NSEC_PER_USEC);
}

// hardware time stamps are not offered
void timecounter_init(struct timecounter *counter, struct cyclecounter *cycles, u64 start)
{
	counter->cc = cycles;
	counter->nsec = start;
}

u64 timecounter_read(struct timecounter *counter)
{
	return counter->nsec;
}

u64 timecounter_cyc2time(const struct timecounter *counter, u64 cycles)
{
	return counter->nsec;
}

int get_device_system_crosststamp(int (*get)(ktime_t *, struct system_counterval_t *, void *), void *context,
				  struct system_time_snapshot *history, struct system_device_crosststamp *stamp)
{
	return -ENODEV;
}
