// The layer's threads: a driver thread that sleeps must not stop the others; mutexes, completions, work queues,
// timers, RCU, SRCU and a threaded interrupt do what Linux drivers expect of them.
#include <linux/completion.h>
#include <linux/delay.h>
#include <linux/hrtimer.h>
#include <linux/interrupt.h>
#include <linux/kthread.h>
#include <linux/mutex.h>
#include <linux/rcupdate.h>
#include <linux/srcu.h>
#include <linux/ww_mutex.h>
#include <linux/workqueue.h>

static DECLARE_COMPLETION(never);      // the answer of a device that takes its time
static DECLARE_COMPLETION(passed_on);  // from one worker thread to the other
static DECLARE_COMPLETION(from_work);
static DECLARE_COMPLETION(from_timer);
static DECLARE_COMPLETION(from_irq);
static DECLARE_COMPLETION(finished);    // one for each of the two threads
static DEFINE_MUTEX(shared);
static DEFINE_WW_CLASS(ww_class);
static bool stuck_woke;
static int counted;

static int stuck(void *unused)
{
	wait_for_completion_timeout(&never, 2 * HZ);
	stuck_woke = true;
	return 7;
}

// holds the mutex while it sleeps, so that the other one has to wait for it
static int first(void *unused)
{
	mutex_lock(&shared);
	complete(&passed_on);
	msleep(50);
	counted = counted * 10 + 1;
	mutex_unlock(&shared);
	complete(&finished);
	return 0;
}

static int second(void *unused)
{
	wait_for_completion(&passed_on);
	mutex_lock(&shared);
	counted = counted * 10 + 2;
	mutex_unlock(&shared);
	complete(&finished);
	return 0;
}

static void waits(struct work_struct *work)
{
	wait_for_completion(&from_work); // for `ends`, on the same queue: that needs another worker
	counted++;
}

static void ends(struct work_struct *work)
{
	complete(&from_work);
}

static void expired(struct timer_list *timer)
{
	complete(&from_timer);
}

static enum hrtimer_restart short_expired(struct hrtimer *timer)
{
	complete(&from_timer);
	return HRTIMER_NORESTART;
}

static void released(struct rcu_head *head)
{
	counted++;
}

static irqreturn_t raised(int irq, void *data)
{
	return completion_done(&from_irq) ? IRQ_NONE : IRQ_WAKE_THREAD;
}

static irqreturn_t handled(int irq, void *data)
{
	msleep(5); // a threaded handler may sleep
	complete_all(&from_irq);
	return IRQ_HANDLED;
}

// 0, or the number of the step that went wrong
static int thread_steps(void)
{
	static DECLARE_WORK(waiting, waits);
	static DECLARE_WORK(ending, ends);
	static DECLARE_DELAYED_WORK(later, ends);
	static struct rcu_head head;
	static struct timer_list timer;
	static struct hrtimer precise;
	static struct ww_mutex ww;
	struct ww_acquire_ctx ctx;
	struct task_struct *device, *a, *b;
	struct workqueue_struct *queue;
	unsigned long start = jiffies;
	struct srcu_struct srcu;
	int idx;

	device = kthread_run(stuck, NULL, "device");
	if (IS_ERR(device))
		return 1;
	counted = 0;
	a = kthread_run(first, NULL, "first");
	b = kthread_run(second, NULL, "second");
	// stopped only once they are done: a thread stopped before it ran would not run at all
	if (IS_ERR(a) || IS_ERR(b) || !wait_for_completion_timeout(&finished, HZ) ||
	    !wait_for_completion_timeout(&finished, HZ) || kthread_stop(a) || kthread_stop(b) || counted != 12)
		return 2;
	queue = alloc_ordered_workqueue("probe", 0);
	queue_work(system_wq, &waiting);
	queue_work(system_wq, &ending);
	if (!flush_work(&waiting) || counted != 13)
		return 3;
	reinit_completion(&from_work);
	queue_delayed_work(queue, &later, msecs_to_jiffies(20));
	if (!wait_for_completion_timeout(&from_work, HZ))
		return 4;
	destroy_workqueue(queue);
	timer_setup(&timer, expired, 0);
	mod_timer(&timer, jiffies + 2);
	if (!wait_for_completion_timeout(&from_timer, HZ))
		return 5;
	hrtimer_setup(&precise, short_expired, CLOCK_MONOTONIC, HRTIMER_MODE_REL);
	hrtimer_start(&precise, ms_to_ktime(3), HRTIMER_MODE_REL);
	if (!wait_for_completion_timeout(&from_timer, HZ))
		return 6;
	call_rcu(&head, released);
	if (counted != 13) // not within the caller's section
		return 7;
	rcu_barrier();
	if (counted != 14 || init_srcu_struct(&srcu))
		return 8;
	idx = srcu_read_lock(&srcu);
	srcu_read_unlock(&srcu, idx);
	synchronize_srcu(&srcu);
	cleanup_srcu_struct(&srcu);
	ww_mutex_init(&ww, &ww_class);
	ww_acquire_init(&ctx, &ww_class);
	if (ww_mutex_lock(&ww, &ctx) || ww_mutex_lock(&ww, &ctx) != -EALREADY)
		return 9;
	ww_mutex_unlock(&ww);
	ww_acquire_fini(&ctx);
	if (request_threaded_irq(1000, raised, handled, IRQF_ONESHOT, "probe", &ww))
		return 10;
	if (!wait_for_completion_timeout(&from_irq, HZ))
		return 11;
	free_irq(1000, &ww);
	// all of that while the first thread slept
	if (stuck_woke || time_after(jiffies, start + HZ + HZ / 2))
		return 12;
	if (kthread_stop(device) != 7 || !stuck_woke)
		return 13;
	return 0;
}

#include "threads_races.h"

// Stays asleep after the test driver is loaded: the network must go on meanwhile.
static int slow_device(void *unused)
{
	wait_for_completion_timeout(&never, 8 * HZ);
	pr_info("probe: the slow device answered\n");
	return 0;
}

static void test_threads(void)
{
	int failed = thread_steps();

	if (!failed)
		failed = race_steps();

	if (failed)
		pr_info("probe: threads step %d failed\n", failed);
	else
		pr_info("probe: threads ok\n");
	kthread_run(slow_device, NULL, "slow");
}
