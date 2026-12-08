// Timers and clocks.
#include <linux/timer.h>
#include <linux/jiffies.h>
#include <linux/ktime.h>
#include <linux/timecounter.h>
#include <linux/ptp_clock_kernel.h>
#include "derp.h"

static struct timer_list *timers[32];
static struct hlist_node *queued; // what timer_pending() looks at

static bool forget(struct timer_list *timer)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(timers); i++)
		if (timers[i] == timer) {
			timers[i] = NULL;
			timer->entry.pprev = NULL;
			return true;
		}
	return false;
}

int mod_timer(struct timer_list *timer, unsigned long expires)
{
	bool pending = forget(timer);
	int i;

	timer->expires = expires;
	for (i = 0; i < ARRAY_SIZE(timers); i++)
		if (!timers[i]) {
			timers[i] = timer;
			timer->entry.pprev = &queued;
			return pending;
		}
	pr_err("derp: too many timers\n");
	return pending;
}

int timer_delete_sync(struct timer_list *timer)
{
	return forget(timer);
}

void timer_init_key(struct timer_list *timer, void (*function)(struct timer_list *), unsigned int flags,
		    const char *name, struct lock_class_key *key)
{
	timer->function = function;
	timer->flags = flags;
	timer->entry.pprev = NULL;
}

void lx_timers_run(void)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(timers); i++) {
		struct timer_list *timer = timers[i];

		if (timer && time_after_eq(jiffies, timer->expires)) {
			forget(timer);
			timer->function(timer);
		}
	}
}

unsigned long round_jiffies(unsigned long when)
{
	return when;
}

// time since DerpOS started, for all clocks
ktime_t ktime_get_with_offset(enum tk_offsets offset)
{
	return ms_to_ktime(dk_time_ms());
}

struct timespec64 ns_to_timespec64(s64 nanoseconds)
{
	struct timespec64 time = { .tv_sec = nanoseconds / NSEC_PER_SEC, .tv_nsec = nanoseconds % NSEC_PER_SEC };

	return time;
}

void ktime_get_clock_ts64(clockid_t clock, struct timespec64 *time)
{
	*time = ns_to_timespec64(dk_time_ms() * NSEC_PER_MSEC);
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
