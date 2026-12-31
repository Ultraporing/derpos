// Interrupts and bottom halves. DerpOS's interrupt handler only counts and wakes; the handlers of the drivers run on
// the layer's interrupt thread, or on whoever of DerpOS looks for packets (lx_run), never twice at once. A handler
// with a thread function gets a thread of its own, as Linux's kernel/irq/manage.c does it.
#include <linux/interrupt.h>
#include <linux/irq_work.h>
#include <linux/kthread.h>
#include <linux/sched.h>
#include <linux/slab.h>
#include <linux/wait.h>
#include "derp.h"
#include "lx_sched.h"

void rcu_scheduler_starting(void);
void srcu_init(void);
void wait_bit_init(void);
void radix_tree_init(void);
void lx_cpu_init(void);

#define MSI_NUMBERS 1024
#define POLL_US 10000UL // handlers of lines DerpOS does not route, and USB transfers, are asked this often

struct action {
	struct list_head list;
	unsigned int irq;
	irq_handler_t handler, thread_fn;
	unsigned long flags;
	const char *name;
	void *data;
	struct task_struct *thread;
	unsigned long seen;     // MSI: how many had come when the handler was asked
	unsigned long woken_at; // polled line without a handler of its own: when the thread was last woken
	int disabled;
	bool wanted, running;
};

static LIST_HEAD(actions);
static DECLARE_WAIT_QUEUE_HEAD(irq_idle);
static DECLARE_BITMAP(msi, MSI_NUMBERS);
static DECLARE_BITMAP(msix, MSI_NUMBERS);

void lx_irq_msi(unsigned int irq)
{
	if (irq < MSI_NUMBERS)
		__set_bit(irq, msi);
}

// A vector of MSI-X: its handler is only asked when a message came.
void lx_irq_msix(unsigned int irq)
{
	if (irq < MSI_NUMBERS) {
		__set_bit(irq, msi);
		__set_bit(irq, msix);
	}
}

static bool sends_msi(unsigned int irq)
{
	return irq < MSI_NUMBERS && test_bit(irq, msi);
}

// the interrupts of an MSI so far; the number is the device's plus one (pci.c)
static unsigned long arrivals(unsigned int irq)
{
	return dk_msi_count(irq - 1);
}

static int irq_thread(void *argument)
{
	struct action *a = argument;

	while (!kthread_should_stop()) {
		set_current_state(TASK_INTERRUPTIBLE);
		if (!a->wanted) {
			if (kthread_should_stop())
				break;
			schedule();
			continue;
		}
		__set_current_state(TASK_RUNNING);
		a->wanted = false;
		a->running = true;
		a->thread_fn(a->irq, a->data);
		a->running = false;
		wake_up_all(&irq_idle);
		// a one-shot line is not asked while this runs: an interrupt that came meanwhile is asked for now
		if (a->flags & IRQF_ONESHOT && sends_msi(a->irq) && arrivals(a->irq) != a->seen)
			lx_softirq_raise();
	}
	__set_current_state(TASK_RUNNING);
	return 0;
}

static irqreturn_t wake_thread(int irq, void *data)
{
	return IRQ_WAKE_THREAD;
}

int request_threaded_irq(unsigned int irq, irq_handler_t handler, irq_handler_t thread_fn, unsigned long flags,
			 const char *name, void *data)
{
	struct action *a;

	if (!handler && !thread_fn)
		return -EINVAL;
	a = kzalloc(sizeof(*a), GFP_KERNEL);
	if (!a)
		return -ENOMEM;
	a->irq = irq;
	a->handler = handler ? handler : wake_thread;
	a->thread_fn = thread_fn;
	a->flags = flags;
	a->name = name;
	a->data = data;
	a->disabled = flags & IRQF_NO_AUTOEN ? 1 : 0;
	a->seen = sends_msi(irq) ? arrivals(irq) : 0;
	if (thread_fn) {
		a->thread = kthread_run(irq_thread, a, "irq/%u", irq);
		if (IS_ERR(a->thread)) {
			kfree(a);
			return -ENOMEM;
		}
	}
	list_add_tail(&a->list, &actions);
	lx_softirq_raise();
	return 0;
}

static bool busy(unsigned int irq)
{
	struct action *a;

	list_for_each_entry(a, &actions, list)
		if (a->irq == irq && a->thread != derp_current_task && (a->wanted || a->running))
			return true;
	return false;
}

// the handlers themselves do not sleep; only their threads can be running
void synchronize_irq(unsigned int irq)
{
	wait_event(irq_idle, !busy(irq));
}

bool synchronize_hardirq(unsigned int irq)
{
	return true;
}

const void *free_irq(unsigned int irq, void *data)
{
	struct action *a;

	list_for_each_entry(a, &actions, list)
		if (a->irq == irq && a->data == data) {
			const char *name = a->name;

			list_del(&a->list);
			if (a->thread)
				kthread_stop(a->thread); // after the run it is in
			kfree(a);
			wake_up_all(&irq_idle); // a run that was only wanted never happens now
			return name;
		}
	return NULL;
}

static void disable(unsigned int irq, int by)
{
	struct action *a;

	list_for_each_entry(a, &actions, list)
		if (a->irq == irq)
			a->disabled = max(a->disabled + by, 0);
}

void disable_irq_nosync(unsigned int irq)
{
	disable(irq, 1);
}

void disable_irq(unsigned int irq)
{
	disable(irq, 1);
	synchronize_irq(irq);
}

bool disable_hardirq(unsigned int irq)
{
	disable(irq, 1);
	return true;
}

void enable_irq(unsigned int irq)
{
	disable(irq, -1);
	lx_softirq_raise();
}

// A thread without a handler of its own cannot say whether its device has something: it runs when an MSI came, and on a
// line DerpOS does not route as often as that is polled.
static bool due(struct action *a)
{
	if (sends_msi(a->irq))
		return arrivals(a->irq) != a->seen;
	if (dk_time_us() - a->woken_at < POLL_US)
		return false;
	a->woken_at = dk_time_us();
	return true;
}

// Handlers are asked on every round; a driver's handler answers IRQ_NONE if its device has nothing.
static void run_handlers(void)
{
	struct action *a, *next;

	list_for_each_entry_safe(a, next, &actions, list) {
		// a one-shot line stays masked until its thread is done
		if (a->disabled || (a->flags & IRQF_ONESHOT && (a->wanted || a->running)))
			continue;
		if (a->handler == wake_thread && !due(a))
			continue;
		if (a->irq < MSI_NUMBERS && test_bit(a->irq, msix) && arrivals(a->irq) == a->seen)
			continue;
		if (sends_msi(a->irq))
			a->seen = arrivals(a->irq);
		if (a->handler(a->irq, a->data) == IRQ_WAKE_THREAD && a->thread) {
			a->wanted = true;
			wake_up_process(a->thread);
		}
	}
}

// ---- tasklets
static struct tasklet_struct *tasklets, **tasklets_end = &tasklets;
static struct tasklet_struct *batch; // taken off the list above, not run yet
static struct task_struct *tasklet_runner;
static DECLARE_WAIT_QUEUE_HEAD(tasklet_idle);

static void append(struct tasklet_struct *t)
{
	t->next = NULL;
	*tasklets_end = t;
	tasklets_end = &t->next;
}

void tasklet_setup(struct tasklet_struct *t, void (*callback)(struct tasklet_struct *))
{
	t->next = NULL;
	t->state = 0;
	atomic_set(&t->count, 0);
	t->callback = callback;
	t->use_callback = true;
	t->data = 0;
}

void tasklet_init(struct tasklet_struct *t, void (*func)(unsigned long), unsigned long data)
{
	tasklet_setup(t, NULL);
	t->use_callback = false;
	t->func = func;
	t->data = data;
}

void __tasklet_schedule(struct tasklet_struct *t)
{
	append(t);
	lx_softirq_raise();
}

void __tasklet_hi_schedule(struct tasklet_struct *t)
{
	__tasklet_schedule(t);
}

// where the list at `at` ends without `t`
static struct tasklet_struct **unlink(struct tasklet_struct **at, struct tasklet_struct *t)
{
	while (*at) {
		if (*at == t)
			*at = t->next;
		else
			at = &(*at)->next;
	}
	return at;
}

// after this it neither runs nor will run, also if it was in the round that is running
void tasklet_kill(struct tasklet_struct *t)
{
	if (tasklet_runner != derp_current_task)
		wait_event(tasklet_idle, !test_bit(TASKLET_STATE_RUN, &t->state));
	unlink(&batch, t);
	tasklets_end = unlink(&tasklets, t);
	clear_bit(TASKLET_STATE_SCHED, &t->state);
}

void lx_tasklets_run(void)
{
	batch = tasklets;
	tasklets = NULL;
	tasklets_end = &tasklets;
	tasklet_runner = derp_current_task;
	while (batch) {
		struct tasklet_struct *now = batch;

		batch = now->next;
		if (atomic_read(&now->count)) { // disabled: it waits
			append(now);
			continue;
		}
		clear_bit(TASKLET_STATE_SCHED, &now->state);
		set_bit(TASKLET_STATE_RUN, &now->state);
		if (now->use_callback)
			now->callback(now);
		else
			now->func(now->data);
		clear_bit(TASKLET_STATE_RUN, &now->state);
		wake_up_all(&tasklet_idle);
	}
	tasklet_runner = NULL;
}

// ---- irq_work: a call from a bottom half soon (SRCU uses it)
static struct irq_work *irq_works;

bool irq_work_queue(struct irq_work *work)
{
	if (atomic_read(&work->node.a_flags) & IRQ_WORK_PENDING)
		return false;
	atomic_or(IRQ_WORK_PENDING, &work->node.a_flags);
	work->node.llist.next = irq_works ? &irq_works->node.llist : NULL;
	irq_works = work;
	lx_softirq_raise();
	return true;
}

void lx_irq_work_run(void)
{
	while (irq_works) {
		struct irq_work *work = irq_works;

		irq_works = work->node.llist.next ? container_of(work->node.llist.next, struct irq_work, node.llist)
						  : NULL;
		atomic_andnot(IRQ_WORK_PENDING, &work->node.a_flags);
		work->func(work);
	}
}

void irq_work_sync(struct irq_work *work)
{
	if (atomic_read(&work->node.a_flags) & IRQ_WORK_PENDING)
		lx_irq_work_run();
}

// ---- the bottom halves. A part that is running (in a thread that sleeps inside it) is left out, so it neither runs
// twice at once nor holds the others up.
#define ONCE(part)                        \
	do {                              \
		static bool running;      \
		if (!running) {           \
			running = true;   \
			part;             \
			running = false;  \
		}                         \
	} while (0)

static void softirq(void)
{
	lx_tick();
	ONCE(run_handlers());
	ONCE(lx_irq_work_run(); lx_timers_run());
	ONCE(lx_phy_run());
	ONCE(lx_usb_run()); // before the bottom halves: its completions hand their packets to them
	ONCE(lx_tasklets_run());
	ONCE(lx_bh_run());
	ONCE(lx_netdev_poll());
}

// DerpOS looks for packets: it need not wait for the interrupt thread
void lx_run(void)
{
	softirq();
}

static bool raised;

void lx_softirq_raise(void)
{
	if (!raised) {
		raised = true;
		dk_irq_raise();
	}
}

// how long the interrupt thread may sleep if no interrupt comes
static unsigned long pause_us(void)
{
	unsigned long longest = 500000; // the PHYs are polled twice a second
	struct action *a;

	list_for_each_entry(a, &actions, list)
		if (!sends_msi(a->irq))
			longest = POLL_US;
	if (lx_usb_active())
		longest = POLL_US;
	return min(longest, lx_timers_next_us());
}

static int softirq_thread(void *unused)
{
	for (;;) {
		unsigned long seen = dk_irq_count();

		raised = false;
		softirq();
		lx_irq_wait(seen, pause_us());
	}
	return 0;
}

void __ref lx_softirq_start(void) // calls __init functions; all of the module stays loaded
{
	static bool started;

	if (started)
		return;
	started = true;
	// SRCU waits and uses its work queue from now on
	lx_cpu_init();
	radix_tree_init();
	wait_bit_init();
	rcu_scheduler_starting();
	srcu_init();
	kthread_run(softirq_thread, NULL, "softirq");
}

// local_bh_enable: the count local_bh_disable raised goes down again; what was raised meanwhile wakes the thread
void __local_bh_enable_ip(unsigned long ip, unsigned int count)
{
	__preempt_count -= count;
}
