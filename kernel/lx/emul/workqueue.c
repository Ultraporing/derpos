// Work queues (include/linux/workqueue.h) on worker threads. One pool of workers serves all queues, and a new worker
// starts whenever work waits and none is free, so a work item that sleeps until another one ran never stops it. The
// same item never runs twice at once, a queue runs at most max_active items. Queues of bottom halves (WQ_BH) run with
// the other bottom halves (irq.c).
//
// work_struct.data: bit 0 pending (work_pending() looks at it), bits 6-47 the queue, bits 52-57 how often the item is
// disabled, bits 58-63 the queue's flush epoch at the time it was queued.
#include <linux/workqueue.h>
#include <linux/kthread.h>
#include <linux/sched.h>
#include <linux/slab.h>
#include <linux/timer.h>
#include <linux/wait.h>
#include <linux/rcupdate.h>
#include "derp.h"
#include "lx_sched.h"

#define PENDING 1UL
#define QUEUE_BITS 0x0000ffffffffffc0UL
#define DISABLE_ONE (1UL << 52)
#define DISABLE_BITS (0x3fUL << 52)
#define EPOCH_SHIFT 58

struct workqueue_struct {
	unsigned int flags;
	int max_active, active;
	unsigned int epoch; // raised by every flush
	char name[24];
} __aligned(64);

struct worker {
	struct list_head list;
	struct work_struct *work; // what it runs
	struct workqueue_struct *queue;
	unsigned int epoch;
	struct task_struct *task;
};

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
static LIST_HEAD(workers);
static DECLARE_WAIT_QUEUE_HEAD(more_work);
static DECLARE_WAIT_QUEUE_HEAD(work_done);
static int idle, starting;
static struct work_struct *bh_running;
static struct workqueue_struct *bh_queue;
static unsigned int bh_epoch;

static unsigned long *bits(struct work_struct *work)
{
	return (unsigned long *)&work->data;
}

static struct workqueue_struct *queue_of(struct work_struct *work)
{
	return (struct workqueue_struct *)(*bits(work) & QUEUE_BITS);
}

static bool queued(struct work_struct *work)
{
	return work_pending(work) && !list_empty(&work->entry);
}

static struct worker *running(struct work_struct *work)
{
	struct worker *w;

	list_for_each_entry(w, &workers, list)
		if (w->work == work)
			return w;
	return NULL;
}

struct work_struct *current_work(void)
{
	struct worker *w;

	list_for_each_entry(w, &workers, list)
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
	list_add_tail(&w->list, &workers);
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
		w->epoch = *bits(work) >> EPOCH_SHIFT;
		*bits(work) &= ~PENDING;
		queue->active++;
		if (next_work())
			kick();
		fn = work->func; // the item may be freed by its function
		fn(work);
		queue->active--;
		w->work = NULL;
		wake_up_all(&work_done);
		cond_resched();
	}
	return 0;
}

static void insert(struct workqueue_struct *queue, struct work_struct *work)
{
	*bits(work) = (*bits(work) & DISABLE_BITS) | (unsigned long)queue | PENDING |
		      (unsigned long)queue->epoch << EPOCH_SHIFT;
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
		bh_running = work;
		bh_queue = queue_of(work);
		bh_epoch = *bits(work) >> EPOCH_SHIFT;
		*bits(work) &= ~PENDING;
		work->func(work);
		bh_running = NULL;
		wake_up_all(&work_done);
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
	list_del_init(&work->entry);
	*bits(work) &= ~PENDING;
	wake_up_all(&work_done);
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
	if (current_work() == work || bh_running == work)
		return;
	wait_event(work_done, !running(work));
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

// was `epoch` current at or before `flush`? (six bits that wrap)
static bool before(unsigned int epoch, unsigned int flush)
{
	return ((flush - epoch) & 63) < 32;
}

// is an item of `queue` queued or running that was queued before the flush of `epoch`? `work`: only this one
static bool outstanding(struct workqueue_struct *queue, unsigned int epoch, struct work_struct *work)
{
	struct work_struct *item;
	struct worker *w;

	list_for_each_entry(item, &pending, entry)
		if ((!work || item == work) && queue_of(item) == queue && before(*bits(item) >> EPOCH_SHIFT, epoch))
			return true;
	list_for_each_entry(item, &bh_pending, entry)
		if ((!work || item == work) && queue_of(item) == queue && before(*bits(item) >> EPOCH_SHIFT, epoch))
			return true;
	list_for_each_entry(w, &workers, list)
		if (w->work && (!work || w->work == work) && w->queue == queue && before(w->epoch, epoch) &&
		    w->task != derp_current_task)
			return true;
	return bh_running && (!work || bh_running == work) && bh_queue == queue && before(bh_epoch, epoch);
}

bool flush_work(struct work_struct *work)
{
	struct workqueue_struct *queue;
	struct worker *w;
	unsigned int epoch;

	if (current_work() == work || bh_running == work)
		return false;
	if (queued(work))
		queue = queue_of(work);
	else if ((w = running(work)))
		queue = w->queue;
	else
		return false;
	epoch = queue->epoch++;
	wait_event(work_done, !outstanding(queue, epoch, work));
	return true;
}

bool flush_delayed_work(struct delayed_work *dwork)
{
	if (timer_delete(&dwork->timer))
		insert(dwork->wq, &dwork->work);
	return flush_work(&dwork->work);
}

void __flush_workqueue(struct workqueue_struct *queue)
{
	unsigned int epoch = queue->epoch++;

	wait_event(work_done, !outstanding(queue, epoch, NULL));
}

void drain_workqueue(struct workqueue_struct *queue)
{
	do
		__flush_workqueue(queue);
	while (outstanding(queue, queue->epoch, NULL));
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
	       (running(work) || bh_running == work ? WORK_BUSY_RUNNING : 0);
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
