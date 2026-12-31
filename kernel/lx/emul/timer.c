// Timers and hrtimers. Both expire in the bottom halves (irq.c): their functions do not sleep.
#include <linux/timer.h>
#include <linux/hrtimer.h>
#include <linux/jiffies.h>
#include <linux/ktime.h>
#include <linux/timerqueue.h>
#include "derp.h"
#include "lx_sched.h"

static HLIST_HEAD(timers);

void timer_init_key(struct timer_list *timer, void (*function)(struct timer_list *), unsigned int flags,
		    const char *name, struct lock_class_key *key)
{
	timer->function = function;
	timer->flags = flags;
	timer->entry.pprev = NULL;
}

ktime_t ktime_add_safe(const ktime_t lhs, const ktime_t rhs)
{
	ktime_t sum = ktime_add_unsafe(lhs, rhs);

	return sum < 0 || sum < lhs || sum < rhs ? KTIME_MAX : sum;
}

static int detach(struct timer_list *timer)
{
	if (!timer_pending(timer))
		return 0;
	hlist_del_init(&timer->entry);
	return 1;
}

int mod_timer(struct timer_list *timer, unsigned long expires)
{
	int pending;

	if (!timer->function) // shut down
		return 0;
	pending = detach(timer);
	timer->expires = expires;
	hlist_add_head(&timer->entry, &timers);
	lx_softirq_raise(); // it may be due earlier than what is slept for
	return pending;
}

int mod_timer_pending(struct timer_list *timer, unsigned long expires)
{
	return timer_pending(timer) ? mod_timer(timer, expires) : 0;
}

int timer_reduce(struct timer_list *timer, unsigned long expires)
{
	if (timer_pending(timer) && time_before_eq(timer->expires, expires))
		return 1;
	return mod_timer(timer, expires);
}

void add_timer(struct timer_list *timer)
{
	mod_timer(timer, timer->expires);
}

void add_timer_on(struct timer_list *timer, int cpu)
{
	add_timer(timer);
}

void add_timer_local(struct timer_list *timer)
{
	add_timer(timer);
}

void add_timer_global(struct timer_list *timer)
{
	add_timer(timer);
}

int timer_delete(struct timer_list *timer)
{
	return detach(timer);
}

// a timer's function never sleeps, so it is not running while anybody else does
int timer_delete_sync(struct timer_list *timer)
{
	return detach(timer);
}

int timer_delete_sync_try(struct timer_list *timer)
{
	return detach(timer);
}

int timer_shutdown(struct timer_list *timer)
{
	int pending = detach(timer);

	timer->function = NULL;
	return pending;
}

int timer_shutdown_sync(struct timer_list *timer)
{
	return timer_shutdown(timer);
}

unsigned long round_jiffies(unsigned long when)
{
	return when;
}

unsigned long round_jiffies_relative(unsigned long delay)
{
	return delay;
}

unsigned long round_jiffies_up(unsigned long when)
{
	return when;
}

unsigned long round_jiffies_up_relative(unsigned long delay)
{
	return delay;
}

unsigned long __round_jiffies_relative(unsigned long delay, int cpu)
{
	return delay;
}

// ---- hrtimers: ordered by their expiry time, all clocks count from DerpOS's start
static struct timerqueue_head hrtimers = { RB_ROOT_CACHED };
static struct hrtimer *hrtimer_in_use;

ktime_t hrtimer_cb_get_time(const struct hrtimer *timer)
{
	return ktime_get();
}

void hrtimer_setup(struct hrtimer *timer, enum hrtimer_restart (*function)(struct hrtimer *), clockid_t clock,
		   enum hrtimer_mode mode)
{
	memset(timer, 0, sizeof(*timer));
	timerqueue_init(&timer->node);
	ACCESS_PRIVATE(timer, function) = function;
}

static int unqueue(struct hrtimer *timer)
{
	if (!(timer->state & HRTIMER_STATE_ENQUEUED))
		return 0;
	timerqueue_del(&hrtimers, &timer->node);
	timer->state = HRTIMER_STATE_INACTIVE;
	return 1;
}

static void enqueue(struct hrtimer *timer)
{
	timerqueue_add(&hrtimers, &timer->node);
	timer->state = HRTIMER_STATE_ENQUEUED;
	lx_softirq_raise();
}

void hrtimer_start_range_ns(struct hrtimer *timer, ktime_t time, u64 range, const enum hrtimer_mode mode)
{
	unqueue(timer);
	if (mode & HRTIMER_MODE_REL)
		time = ktime_add_safe(ktime_get(), time);
	hrtimer_set_expires(timer, time);
	enqueue(timer);
}

int hrtimer_try_to_cancel(struct hrtimer *timer)
{
	return hrtimer_in_use == timer ? -1 : unqueue(timer);
}

int hrtimer_cancel(struct hrtimer *timer)
{
	return unqueue(timer);
}

bool hrtimer_active(const struct hrtimer *timer)
{
	return timer->state & HRTIMER_STATE_ENQUEUED || hrtimer_in_use == timer;
}

u64 hrtimer_forward(struct hrtimer *timer, ktime_t now, ktime_t interval)
{
	s64 late = ktime_sub(now, hrtimer_get_expires(timer));
	u64 times;

	if (late < 0 || interval <= 0)
		return 0;
	times = div64_s64(late, interval) + 1;
	hrtimer_add_expires(timer, times * interval);
	return times;
}

static void hrtimers_run(void)
{
	ktime_t now = ktime_get();
	struct timerqueue_node *node;
	int left = 1000; // one that restarts without moving on waits for the next round

	while (left-- && (node = timerqueue_getnext(&hrtimers)) && node->expires <= now) {
		struct hrtimer *timer = container_of(node, struct hrtimer, node);
		enum hrtimer_restart again;

		unqueue(timer);
		hrtimer_in_use = timer;
		again = ACCESS_PRIVATE(timer, function)(timer);
		hrtimer_in_use = NULL;
		if (again == HRTIMER_RESTART && !(timer->state & HRTIMER_STATE_ENQUEUED))
			enqueue(timer);
	}
}

void lx_timers_run(void)
{
	struct timer_list *timer;
	struct hlist_node *next;
	HLIST_HEAD(due);

	// taken off first: one that sets itself again for now runs in the next round
	hlist_for_each_entry_safe(timer, next, &timers, entry)
		if (time_after_eq(jiffies, timer->expires)) {
			hlist_del(&timer->entry);
			hlist_add_head(&timer->entry, &due);
		}
	while (!hlist_empty(&due)) {
		timer = hlist_entry(due.first, struct timer_list, entry);
		hlist_del_init(&timer->entry);
		timer->function(timer);
	}
	hrtimers_run();
}

unsigned long lx_timers_next_us(void)
{
	struct timerqueue_node *node = timerqueue_getnext(&hrtimers);
	struct timer_list *timer;
	unsigned long next = ~0UL;

	hlist_for_each_entry(timer, &timers, entry) {
		long wait = timer->expires - jiffies;

		next = min_t(unsigned long, next, max_t(long, wait, 1) * (USEC_PER_SEC / HZ));
	}
	if (node) {
		s64 wait = ktime_us_delta(node->expires, ktime_get());

		next = min_t(unsigned long, next, max_t(s64, wait, 1));
	}
	return next;
}
