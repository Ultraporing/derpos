// Kernel threads (include/linux/kthread.h) and kthread workers, each on a thread of DerpOS.
#include <linux/kthread.h>
#include <linux/completion.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/timer.h>
#include "derp.h"
#include "lx_sched.h"

struct kthread {
	struct task_struct *task;
	int (*fn)(void *data);
	void *data;
	int result;
	bool stop, park;
	struct completion exited, parked;
};

static struct kthread *of(struct task_struct *task)
{
	return tsk_is_kthread(task);
}

static void run(void *argument)
{
	struct kthread *k = argument;

	lx_task_run(k->task);
	// created stopped: until somebody wakes it
	schedule();
	k->result = k->stop ? -EINTR : k->fn(k->data);
	__set_current_state(TASK_RUNNING);
	complete_all(&k->exited);
}

struct task_struct *kthread_create_on_node(int (*threadfn)(void *data), void *data, int node, const char namefmt[], ...)
{
	struct kthread *k = kzalloc(sizeof(*k), GFP_KERNEL);
	char name[TASK_COMM_LEN];
	va_list args;

	va_start(args, namefmt);
	vsnprintf(name, sizeof(name), namefmt, args);
	va_end(args);
	if (!k || !(k->task = lx_task_new(name))) {
		kfree(k);
		return ERR_PTR(-ENOMEM);
	}
	k->fn = threadfn;
	k->data = data;
	init_completion(&k->exited);
	init_completion(&k->parked);
	k->task->flags |= PF_KTHREAD;
	k->task->worker_private = k;
	k->task->__state = TASK_UNINTERRUPTIBLE;
	dk_thread(run, k);
	return k->task;
}

struct task_struct *kthread_create_on_cpu(int (*threadfn)(void *data), void *data, unsigned int cpu,
					  const char *namefmt)
{
	return kthread_create_on_node(threadfn, data, NUMA_NO_NODE, namefmt, cpu);
}

bool kthread_should_stop(void)
{
	struct kthread *k = of(derp_current_task);

	return k && k->stop;
}

bool kthread_should_park(void)
{
	struct kthread *k = of(derp_current_task);

	return k && k->park;
}

bool kthread_should_stop_or_park(void)
{
	return kthread_should_stop() || kthread_should_park();
}

bool kthread_freezable_should_stop(bool *was_frozen)
{
	if (was_frozen)
		*was_frozen = false;
	return kthread_should_stop();
}

void *kthread_func(struct task_struct *task)
{
	struct kthread *k = of(task);

	return k ? k->fn : NULL;
}

void *kthread_data(struct task_struct *task)
{
	return of(task)->data;
}

void kthread_parkme(void)
{
	struct kthread *k = of(derp_current_task);

	while (k && k->park) {
		set_current_state(TASK_PARKED);
		complete(&k->parked);
		schedule();
	}
	__set_current_state(TASK_RUNNING);
}

int kthread_park(struct task_struct *task)
{
	struct kthread *k = of(task);

	if (k->park)
		return -EBUSY;
	k->park = true;
	if (task != derp_current_task) {
		reinit_completion(&k->parked);
		wake_up_state(task, TASK_NORMAL);
		wait_for_completion(&k->parked);
	}
	return 0;
}

void kthread_unpark(struct task_struct *task)
{
	struct kthread *k = of(task);

	k->park = false;
	wake_up_state(task, TASK_PARKED);
}

int kthread_stop(struct task_struct *task)
{
	struct kthread *k = of(task);
	int result;

	k->stop = true;
	kthread_unpark(task);
	wake_up_process(task);
	wait_for_completion(&k->exited);
	// its thread has left this code: it did not sleep after completing
	result = k->result;
	lx_task_free(task);
	kfree(k);
	return result;
}

int kthread_stop_put(struct task_struct *task)
{
	return kthread_stop(task);
}

void kthread_bind(struct task_struct *task, unsigned int cpu)
{
}

void kthread_bind_mask(struct task_struct *task, const struct cpumask *mask)
{
}

void get_kthread_comm(char *buf, size_t size, struct task_struct *task)
{
	strscpy(buf, task->comm, size);
}

// ---- workers: a kthread that runs what is queued for it, one item after the other
void __kthread_init_worker(struct kthread_worker *worker, const char *name, struct lock_class_key *key)
{
	memset(worker, 0, sizeof(*worker));
	raw_spin_lock_init(&worker->lock);
	INIT_LIST_HEAD(&worker->work_list);
	INIT_LIST_HEAD(&worker->delayed_work_list);
}

int kthread_worker_fn(void *argument)
{
	struct kthread_worker *worker = argument;

	worker->task = derp_current_task;
	for (;;) {
		struct kthread_work *work;

		set_current_state(TASK_INTERRUPTIBLE);
		if (kthread_should_stop())
			break;
		if (list_empty(&worker->work_list)) {
			schedule();
			continue;
		}
		__set_current_state(TASK_RUNNING);
		work = list_first_entry(&worker->work_list, struct kthread_work, node);
		list_del_init(&work->node);
		worker->current_work = work;
		work->func(work);
		worker->current_work = NULL;
		cond_resched();
	}
	__set_current_state(TASK_RUNNING);
	return 0;
}

static void insert(struct kthread_worker *worker, struct kthread_work *work, struct list_head *before)
{
	list_add_tail(&work->node, before);
	work->worker = worker;
	// one that sleeps inside a work item is not to be woken from that sleep
	if (!worker->current_work && worker->task)
		wake_up_process(worker->task);
}

static bool idle(struct kthread_work *work)
{
	return list_empty(&work->node) && !work->canceling;
}

bool kthread_queue_work(struct kthread_worker *worker, struct kthread_work *work)
{
	if (!idle(work))
		return false;
	insert(worker, work, &worker->work_list);
	return true;
}

void kthread_delayed_work_timer_fn(struct timer_list *timer)
{
	struct kthread_delayed_work *dwork = timer_container_of(dwork, timer, timer);
	struct kthread_work *work = &dwork->work;

	list_del_init(&work->node);
	if (!work->canceling)
		insert(work->worker, work, &work->worker->work_list);
}

bool kthread_queue_delayed_work(struct kthread_worker *worker, struct kthread_delayed_work *dwork, unsigned long delay)
{
	struct kthread_work *work = &dwork->work;

	if (!idle(work))
		return false;
	if (!delay) {
		insert(worker, work, &worker->work_list);
		return true;
	}
	list_add(&work->node, &worker->delayed_work_list);
	work->worker = worker;
	dwork->timer.expires = jiffies + delay;
	add_timer(&dwork->timer);
	return true;
}

struct flush {
	struct kthread_work work;
	struct completion done;
};

static void flushed(struct kthread_work *work)
{
	complete(&container_of(work, struct flush, work)->done);
}

// waits until `work` (NULL: all that is queued) has run
static void flush(struct kthread_worker *worker, struct kthread_work *work)
{
	struct flush f;
	struct list_head *before;

	if (!worker || worker->task == derp_current_task)
		return;
	kthread_init_work(&f.work, flushed);
	init_completion(&f.done);
	if (!work)
		before = &worker->work_list;
	else if (!list_empty(&work->node))
		before = work->node.next;
	else if (worker->current_work == work)
		before = worker->work_list.next;
	else
		return;
	insert(worker, &f.work, before);
	wait_for_completion(&f.done);
}

void kthread_flush_work(struct kthread_work *work)
{
	flush(work->worker, work);
}

void kthread_flush_worker(struct kthread_worker *worker)
{
	flush(worker, NULL);
}

static bool cancel(struct kthread_work *work, struct timer_list *timer)
{
	if (timer)
		timer_delete_sync(timer);
	if (list_empty(&work->node))
		return false;
	list_del_init(&work->node);
	return true;
}

static bool cancel_sync(struct kthread_work *work, struct timer_list *timer)
{
	struct kthread_worker *worker = work->worker;
	bool pending;

	if (!worker)
		return false;
	work->canceling++; // it may not queue itself again while it is waited for
	pending = cancel(work, timer);
	if (worker->current_work == work)
		flush(worker, work);
	work->canceling--;
	return pending;
}

bool kthread_cancel_work_sync(struct kthread_work *work)
{
	return cancel_sync(work, NULL);
}

bool kthread_cancel_delayed_work_sync(struct kthread_delayed_work *dwork)
{
	return cancel_sync(&dwork->work, &dwork->timer);
}

bool kthread_mod_delayed_work(struct kthread_worker *worker, struct kthread_delayed_work *dwork, unsigned long delay)
{
	bool pending;

	if (dwork->work.canceling)
		return false;
	pending = cancel(&dwork->work, &dwork->timer);
	kthread_queue_delayed_work(worker, dwork, delay);
	return pending;
}

static struct kthread_worker *new_worker(unsigned int flags, const char *name)
{
	struct kthread_worker *worker = kzalloc(sizeof(*worker), GFP_KERNEL);
	struct task_struct *task;

	if (!worker)
		return ERR_PTR(-ENOMEM);
	kthread_init_worker(worker);
	worker->flags = flags;
	task = kthread_create(kthread_worker_fn, worker, "%s", name);
	if (IS_ERR(task)) {
		kfree(worker);
		return ERR_CAST(task);
	}
	worker->task = task;
	return worker;
}

struct kthread_worker *kthread_create_worker_on_node(unsigned int flags, int node, const char namefmt[], ...)
{
	char name[TASK_COMM_LEN];
	va_list args;

	va_start(args, namefmt);
	vsnprintf(name, sizeof(name), namefmt, args);
	va_end(args);
	return new_worker(flags, name);
}

struct kthread_worker *kthread_create_worker_on_cpu(int cpu, unsigned int flags, const char namefmt[])
{
	char name[TASK_COMM_LEN];

	snprintf(name, sizeof(name), namefmt, cpu);
	return new_worker(flags, name);
}

void kthread_destroy_worker(struct kthread_worker *worker)
{
	kthread_flush_worker(worker);
	kthread_stop(worker->task);
	kfree(worker);
}
