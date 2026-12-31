// Work queues (include/linux/workqueue.h) on worker threads. One pool of workers serves all queues, and a new worker
// starts whenever work waits and none is free, so a work item that sleeps until another one ran never stops it. The
// same item never runs twice at once, a queue runs at most max_active items. Queues of bottom halves (WQ_BH) run with
// the other bottom halves (irq.c).
//
// work_struct.data: bit 0 pending (work_pending() looks at it), bits 6-47 the queue, bits 52-57 how often the item is
// disabled, bits 58-63 the colour it was queued with.
//
// Flushing, as Linux does it: a queue counts what is queued or running per colour. __flush_workqueue moves on to the
// next colour, once nothing of that colour is left from 64 flushes ago, and waits for the colours before. flush_work
// follows the one instance it waits for from the queue to the worker that runs it.
#include <linux/workqueue.h>
#include <linux/kthread.h>
#include <linux/sched.h>
#include <linux/slab.h>
#include <linux/timer.h>
#include <linux/wait.h>
#include <linux/rcupdate.h>
#include "derp.h"
#include "lx_sched.h"
#include "workqueue.h"

#define SYSTEM_QUEUE(symbol, flag)                                                                             \
	static struct workqueue_struct the_##symbol = { .flags = flag, .max_active = WQ_DFL_ACTIVE, .name = #symbol }; \
	struct workqueue_struct *symbol = &the_##symbol

SYSTEM_QUEUE(system_wq, 0);
SYSTEM_QUEUE(system_percpu_wq, 0);
SYSTEM_QUEUE(system_highpri_wq, WQ_HIGHPRI);
SYSTEM_QUEUE(system_long_wq, 0);
SYSTEM_QUEUE(system_unbound_wq, WQ_UNBOUND);
SYSTEM_QUEUE(system_dfl_wq, WQ_UNBOUND);
SYSTEM_QUEUE(system_freezable_wq, WQ_FREEZABLE);
SYSTEM_QUEUE(system_power_efficient_wq, WQ_POWER_EFFICIENT);
SYSTEM_QUEUE(system_freezable_power_efficient_wq, WQ_FREEZABLE);
SYSTEM_QUEUE(system_bh_wq, WQ_BH);
SYSTEM_QUEUE(system_bh_highpri_wq, WQ_BH | WQ_HIGHPRI);

static LIST_HEAD(pending);    // queued for the workers, oldest first
static LIST_HEAD(bh_pending); // queued for the bottom halves
LIST_HEAD(lx_workers);
DECLARE_WAIT_QUEUE_HEAD(lx_work_done);
struct work_struct *lx_bh_work; // what the bottom halves run
static DECLARE_WAIT_QUEUE_HEAD(more_work);
static int idle, starting;

struct work_struct *current_work(void)
{
	struct worker *w;

	list_for_each_entry(w, &lx_workers, list)
		if (w->task == derp_current_task)
			return w->work;
	return NULL;
}

// the oldest item a worker may take now
static struct work_struct *next_work(void)
{
	struct work_struct *work;

	list_for_each_entry(work, &pending, entry) {
		struct workqueue_struct *queue = queue_of(work);

		if (queue->active < queue->max_active && !running(work))
			return work;
	}
	return NULL;
}

static int worker_fn(void *argument);

// somebody is to take the next item
static void kick(void)
{
	struct worker *w;

	if (idle) {
		wake_up(&more_work);
		return;
	}
	if (starting || !(w = kzalloc(sizeof(*w), GFP_KERNEL)))
		return;
	w->task = kthread_create(worker_fn, w, "kworker");
	if (IS_ERR(w->task)) {
		kfree(w);
		return;
	}
	starting++;
	list_add_tail(&w->list, &lx_workers);
	wake_up_process(w->task);
}

static int worker_fn(void *argument)
{
	struct worker *w = argument;

	starting--;
	while (!kthread_should_stop()) {
		struct work_struct *work = next_work();
		struct workqueue_struct *queue;
		work_func_t fn;

		if (!work) {
			DEFINE_WAIT(wait);

			idle++;
			prepare_to_wait_exclusive(&more_work, &wait, TASK_IDLE);
			if (!next_work())
				schedule();
			finish_wait(&more_work, &wait);
			idle--;
			continue;
		}
		queue = queue_of(work);
		list_del_init(&work->entry);
		w->work = work;
		w->queue = queue;
		w->colour = *bits(work) >> COLOUR_SHIFT;
		*bits(work) &= ~PENDING;
		queue->active++;
		lx_work_taken(work, w);
		if (next_work())
			kick();
		fn = work->func; // the item may be freed by its function
		fn(work);
		queue->active--;
		w->work = NULL;
		lx_work_retire(queue, w->colour, w);
		cond_resched();
	}
	return 0;
}

static void insert(struct workqueue_struct *queue, struct work_struct *work)
{
	unsigned long colour = queue->sequence % COLOURS;

	*bits(work) = (*bits(work) & DISABLE_BITS) | (unsigned long)queue | PENDING | colour << COLOUR_SHIFT;
	queue->in_flight[colour]++;
	if (queue->flags & WQ_BH) {
		list_add_tail(&work->entry, &bh_pending);
		lx_softirq_raise();
	} else {
		list_add_tail(&work->entry, &pending);
		if (next_work())
			kick();
	}
}

void lx_bh_run(void)
{
	LIST_HEAD(now);

	// what is queued while they run is for the next round
	list_splice_init(&bh_pending, &now);
	while (!list_empty(&now)) {
		struct work_struct *work = list_first_entry(&now, struct work_struct, entry);

		list_del_init(&work->entry);
		lx_bh_work = work;
		struct workqueue_struct *bh_queue = queue_of(work);
		unsigned int bh_colour = *bits(work) >> COLOUR_SHIFT;
		*bits(work) &= ~PENDING;
		lx_work_taken(work, BH_OWNER);
		work->func(work);
		lx_bh_work = NULL;
		lx_work_retire(bh_queue, bh_colour, BH_OWNER);
	}
}

static bool claim(struct work_struct *work)
{
	if (*bits(work) & DISABLE_BITS || *bits(work) & PENDING)
		return false;
	*bits(work) |= PENDING;
	return true;
}

bool queue_work_on(int cpu, struct workqueue_struct *queue, struct work_struct *work)
{
	if (!claim(work))
		return false;
	insert(queue, work);
	return true;
}

bool queue_work_node(int node, struct workqueue_struct *queue, struct work_struct *work)
{
	return queue_work_on(0, queue, work);
}

void delayed_work_timer_fn(struct timer_list *timer)
{
	struct delayed_work *dwork = timer_container_of(dwork, timer, timer);

	insert(dwork->wq, &dwork->work);
}

bool queue_delayed_work_on(int cpu, struct workqueue_struct *queue, struct delayed_work *dwork, unsigned long delay)
{
	if (!claim(&dwork->work))
		return false;
	dwork->wq = queue;
	dwork->cpu = cpu;
	if (!delay) {
		insert(queue, &dwork->work);
	} else {
		dwork->timer.expires = jiffies + delay;
		add_timer(&dwork->timer);
	}
	return true;
}

// takes a pending item back; false if it was not pending
bool cancel_work(struct work_struct *work)
{
	if (!work_pending(work))
		return false;
	if (!list_empty(&work->entry)) { // queued, not only on its way (timer, grace period)
		list_del_init(&work->entry);
		lx_work_dropped(work);
	}
	*bits(work) &= ~PENDING;
	wake_up_all(&lx_work_done);
	return true;
}

bool cancel_delayed_work(struct delayed_work *dwork)
{
	if (timer_delete(&dwork->timer)) {
		*bits(&dwork->work) &= ~PENDING;
		return true;
	}
	return cancel_work(&dwork->work);
}

bool mod_delayed_work_on(int cpu, struct workqueue_struct *queue, struct delayed_work *dwork, unsigned long delay)
{
	bool was = cancel_delayed_work(dwork);

	queue_delayed_work_on(cpu, queue, dwork, delay);
	return was;
}

// waits until no worker runs it any more (not for the item that asks about itself)
static void wait_until_done(struct work_struct *work)
{
	if (current_work() == work || lx_bh_work == work)
		return;
	wait_event(lx_work_done, !running(work));
}

bool cancel_work_sync(struct work_struct *work)
{
	bool was;

	*bits(work) += DISABLE_ONE; // it may not queue itself again meanwhile
	was = cancel_work(work);
	wait_until_done(work);
	*bits(work) -= DISABLE_ONE;
	return was;
}

bool cancel_delayed_work_sync(struct delayed_work *dwork)
{
	bool was;

	*bits(&dwork->work) += DISABLE_ONE;
	was = cancel_delayed_work(dwork);
	wait_until_done(&dwork->work);
	*bits(&dwork->work) -= DISABLE_ONE;
	return was;
}

bool disable_work(struct work_struct *work)
{
	*bits(work) += DISABLE_ONE;
	return cancel_work(work);
}

bool disable_work_sync(struct work_struct *work)
{
	bool was = disable_work(work);

	wait_until_done(work);
	return was;
}

bool enable_work(struct work_struct *work)
{
	if (*bits(work) & DISABLE_BITS)
		*bits(work) -= DISABLE_ONE;
	return !(*bits(work) & DISABLE_BITS);
}

bool disable_delayed_work(struct delayed_work *dwork)
{
	*bits(&dwork->work) += DISABLE_ONE;
	return cancel_delayed_work(dwork);
}

bool disable_delayed_work_sync(struct delayed_work *dwork)
{
	bool was = disable_delayed_work(dwork);

	wait_until_done(&dwork->work);
	return was;
}

bool enable_delayed_work(struct delayed_work *dwork)
{
	return enable_work(&dwork->work);
}

bool flush_delayed_work(struct delayed_work *dwork)
{
	if (timer_delete(&dwork->timer))
		insert(dwork->wq, &dwork->work);
	return flush_work(&dwork->work);
}

struct workqueue_struct *alloc_workqueue_noprof(const char *format, unsigned int flags, int max_active, ...)
{
	struct workqueue_struct *queue = kzalloc(sizeof(*queue), GFP_KERNEL);
	va_list args;

	if (!queue)
		return NULL;
	va_start(args, max_active);
	vsnprintf(queue->name, sizeof(queue->name), format, args);
	va_end(args);
	queue->flags = flags;
	queue->max_active = max_active > 0 ? max_active : WQ_DFL_ACTIVE;
	return queue;
}

void destroy_workqueue(struct workqueue_struct *queue)
{
	drain_workqueue(queue);
	kfree(queue);
}

void workqueue_set_max_active(struct workqueue_struct *queue, int max_active)
{
	queue->max_active = max_active > 0 ? max_active : WQ_DFL_ACTIVE;
	if (next_work())
		kick();
}

unsigned int work_busy(struct work_struct *work)
{
	return (work_pending(work) ? WORK_BUSY_PENDING : 0) |
	       (running(work) || lx_bh_work == work ? WORK_BUSY_RUNNING : 0);
}

static void rcu_work_ready(struct rcu_head *head)
{
	struct rcu_work *rwork = container_of(head, struct rcu_work, rcu);

	insert(rwork->wq, &rwork->work);
}

bool queue_rcu_work(struct workqueue_struct *queue, struct rcu_work *rwork)
{
	if (!claim(&rwork->work))
		return false;
	INIT_LIST_HEAD(&rwork->work.entry);
	rwork->wq = queue;
	call_rcu(&rwork->rcu, rcu_work_ready);
	return true;
}

bool flush_rcu_work(struct rcu_work *rwork)
{
	if (work_pending(&rwork->work) && list_empty(&rwork->work.entry))
		rcu_barrier();
	return flush_work(&rwork->work);
}

int schedule_on_each_cpu(work_func_t fn)
{
	struct work_struct *work = kzalloc(sizeof(*work), GFP_KERNEL);

	if (!work)
		return -ENOMEM;
	INIT_WORK(work, fn);
	queue_work(system_wq, work);
	flush_work(work);
	kfree(work);
	return 0;
}
