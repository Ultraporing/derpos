// Tasks and sleeping. Every thread that runs module code has a task_struct, named by `current`; a thread that sleeps
// gives DerpOS's lock back (dk_sleep) and finds `current` again when it wakes. See lx_sched.h.
#include <linux/delay.h>
#include <linux/mm_types.h>
#include <linux/rwsem.h>
#include <linux/sched.h>
#include <linux/sched/signal.h>
#include <linux/signal.h>
#include <linux/sched/task.h>
#include <linux/sched/wake_q.h>
#include <linux/sched/debug.h>
#include <linux/wait.h>
#include <linux/hrtimer.h>
#include <linux/jiffies.h>
#include "derp.h"
#include "lx_sched.h"

unsigned long volatile __cacheline_aligned_in_smp jiffies;
int __preempt_count;
enum system_states system_state = SYSTEM_RUNNING;
struct task_struct *derp_current_task;

// how long a sleeper without a time limit sleeps before it looks again; a wake-up ends the sleep at once
#define LONG_SLEEP_US 1000000UL
#define JIFFY_US (USEC_PER_SEC / HZ)

struct lx_task {
	struct task_struct task;
	struct list_head idle; // among the tasks for DerpOS's callers
};

static LIST_HEAD(idle_tasks);
static pid_t last_pid;

void lx_tick(void)
{
	jiffies = dk_time_ms() / (1000 / HZ);
}

// no signals, groups or process ids of their own: all tasks share one
static struct signal_struct no_signals;

// The memory of a caller whose program has no `mm_struct` of its own yet (gpu/mm.c makes one when a program calls a
// DRM driver), and of DerpOS's other callers. No areas, never freed, without users: nothing follows it.
static struct mm_struct program_mm = { .mm_count = ATOMIC_INIT(1 << 30) };

// which program's memory a copy is from or to (dk_copy_in): 0 for the calling thread's program, ~0 for none
unsigned long lx_user_mm(void)
{
	struct mm_struct *mm = current->mm;

	if (!mm)
		return ~0UL;
	return mm == &program_mm ? 0 : (unsigned long)mm;
}
EXPORT_SYMBOL(lx_user_mm);

struct task_struct *lx_task_new(const char *name)
{
	struct lx_task *t = dk_alloc(sizeof(*t), 128);

	if (!t)
		return NULL;
	t->task.__state = TASK_RUNNING;
	t->task.signal = &no_signals;
	t->task.group_leader = &t->task;
	refcount_set(&t->task.usage, 1 << 20); // tasks of DerpOS's callers stay; kthread_stop frees a kthread's
	t->task.pid = t->task.tgid = ++last_pid;
	t->task.prio = t->task.normal_prio = t->task.static_prio = DEFAULT_PRIO;
	strscpy(t->task.comm, name, sizeof(t->task.comm));
	raw_spin_lock_init(&t->task.pi_lock);
	INIT_LIST_HEAD(&t->idle);
	return &t->task;
}

void lx_task_free(struct task_struct *task)
{
	dk_free(container_of(task, struct lx_task, task));
}

void lx_task_run(struct task_struct *task)
{
	derp_current_task = task;
	__preempt_count = 0;
	lx_tick();
}

// A thread of DerpOS calls into the modules (src/lx/threads.rs): it needs a task of its own while it is inside.
void *lx_enter(void)
{
	struct task_struct *task;

	lx_softirq_start();
	if (list_empty(&idle_tasks)) {
		task = lx_task_new("derpos");
	} else {
		struct lx_task *t = list_first_entry(&idle_tasks, struct lx_task, idle);

		list_del_init(&t->idle);
		task = &t->task;
	}
	if (task) {
		static bool ready;
		struct mm_struct *mm = (struct mm_struct *)dk_mm_current();

		if (!ready)
			init_rwsem(&program_mm.mmap_lock);
		ready = true;
		task->mm = task->active_mm = mm ? mm : &program_mm;
	}
	if (task) {
		task->__state = TASK_RUNNING;
		// no signal left over from the caller before
		clear_tsk_thread_flag(task, TIF_SIGPENDING);
		sigemptyset(&task->pending.signal);
		lx_task_run(task);
	}
	return task;
}

void lx_leave(void *task)
{
	if (task)
		list_add(&container_of((struct task_struct *)task, struct lx_task, task)->idle, &idle_tasks);
}

// ---- signals: a program waiting in a driver is woken as in Linux when it has a signal or is being ended
#define SIGNAL_LOOK_US 100000UL

// true if the wait is over: the program has a signal (or is being ended) and the sleep allows that
static bool signalled(struct task_struct *task)
{
	unsigned int how = dk_interrupted(), state = READ_ONCE(task->__state);

	if (!how)
		return false;
	set_tsk_thread_flag(task, TIF_SIGPENDING);
	if (how > 1)
		sigaddset(&task->pending.signal, SIGKILL);
	if (!(state & TASK_INTERRUPTIBLE) && !(how > 1 && (state & TASK_WAKEKILL)))
		return false;
	WRITE_ONCE(task->__state, TASK_RUNNING);
	return true;
}

// ---- giving the processor away. `current` and the preempt count are the sleeper's again afterwards.
void lx_sleep_us(unsigned long microseconds)
{
	struct task_struct *me = derp_current_task;
	int count = __preempt_count;

	if (signalled(me))
		return;
	dk_sleep((unsigned long)me, min(microseconds, SIGNAL_LOOK_US));
	derp_current_task = me;
	__preempt_count = count;
	lx_tick();
	signalled(me);
}

void lx_irq_wait(unsigned long seen, unsigned long microseconds)
{
	struct task_struct *me = derp_current_task;
	int count = __preempt_count;

	if (microseconds)
		dk_irq_wait(seen, microseconds);
	else
		dk_yield();
	derp_current_task = me;
	__preempt_count = count;
	lx_tick();
}

static void let_others_run(void)
{
	struct task_struct *me = derp_current_task;
	int count = __preempt_count;

	dk_yield();
	derp_current_task = me;
	__preempt_count = count;
	lx_tick();
}

void __sched schedule(void)
{
	struct task_struct *me = derp_current_task;

	if (READ_ONCE(me->__state) == TASK_RUNNING) {
		let_others_run();
		return;
	}
	while (READ_ONCE(me->__state) != TASK_RUNNING)
		lx_sleep_us(LONG_SLEEP_US);
}

void __sched schedule_preempt_disabled(void)
{
	preempt_enable();
	schedule();
	preempt_disable();
}

signed long __sched schedule_timeout(signed long timeout)
{
	struct task_struct *me = derp_current_task;
	unsigned long end;
	long left;

	if (timeout == MAX_SCHEDULE_TIMEOUT) {
		schedule();
		return timeout;
	}
	if (timeout < 0) {
		__set_current_state(TASK_RUNNING);
		return 0;
	}
	lx_tick();
	end = jiffies + timeout;
	if (READ_ONCE(me->__state) == TASK_RUNNING)
		let_others_run();
	// one jiffy more than asked: the first may be nearly over
	while (READ_ONCE(me->__state) != TASK_RUNNING && time_before_eq(jiffies, end))
		lx_sleep_us(min((end - jiffies + 1) * JIFFY_US, LONG_SLEEP_US));
	__set_current_state(TASK_RUNNING);
	left = end - jiffies;
	return left < 0 ? 0 : min(left, timeout);
}

signed long __sched schedule_timeout_interruptible(signed long timeout)
{
	__set_current_state(TASK_INTERRUPTIBLE);
	return schedule_timeout(timeout);
}

signed long __sched schedule_timeout_uninterruptible(signed long timeout)
{
	__set_current_state(TASK_UNINTERRUPTIBLE);
	return schedule_timeout(timeout);
}

signed long __sched schedule_timeout_killable(signed long timeout)
{
	__set_current_state(TASK_KILLABLE);
	return schedule_timeout(timeout);
}

signed long __sched schedule_timeout_idle(signed long timeout)
{
	__set_current_state(TASK_IDLE);
	return schedule_timeout(timeout);
}

void __sched io_schedule(void)
{
	schedule();
}

long __sched io_schedule_timeout(long timeout)
{
	return schedule_timeout(timeout);
}

// until `*expires` (relative or absolute); 0 once that time has passed, -EINTR if woken before
int __sched schedule_hrtimeout_range(ktime_t *expires, u64 delta, const enum hrtimer_mode mode)
{
	struct task_struct *me = derp_current_task;
	s64 end, left;

	if (!expires) {
		schedule();
		return -EINTR;
	}
	if (*expires == 0) {
		__set_current_state(TASK_RUNNING);
		return 0;
	}
	end = ktime_to_us(*expires) + (mode & HRTIMER_MODE_REL ? (s64)dk_time_us() : 0);
	if (READ_ONCE(me->__state) == TASK_RUNNING)
		let_others_run();
	while (READ_ONCE(me->__state) != TASK_RUNNING && (left = end - (s64)dk_time_us()) > 0)
		lx_sleep_us(min_t(s64, left, LONG_SLEEP_US));
	left = end - (s64)dk_time_us();
	__set_current_state(TASK_RUNNING);
	return left > 0 ? -EINTR : 0;
}

int __sched schedule_hrtimeout(ktime_t *expires, const enum hrtimer_mode mode)
{
	return schedule_hrtimeout_range(expires, 0, mode);
}

int __sched __cond_resched(void)
{
	let_others_run();
	return 0;
}

void __sched yield(void)
{
	let_others_run();
}

// ---- waking
static int wake_task(struct task_struct *task, unsigned int state)
{
	if (!(READ_ONCE(task->__state) & state))
		return 0;
	WRITE_ONCE(task->__state, TASK_RUNNING);
	dk_wake((unsigned long)task);
	return 1;
}

int wake_up_state(struct task_struct *task, unsigned int state)
{
	return wake_task(task, state);
}

int wake_up_process(struct task_struct *task)
{
	return wake_task(task, TASK_NORMAL);
}

int default_wake_function(wait_queue_entry_t *entry, unsigned int mode, int flags, void *key)
{
	return wake_task(entry->private, mode);
}

// wake-ups collected under a lock (mutex, rwsem, semaphore) and done after it, as kernel/sched/core.c does
static bool collect(struct wake_q_head *head, struct task_struct *task)
{
	struct wake_q_node *node = &task->wake_q;

	if (cmpxchg_relaxed(&node->next, NULL, WAKE_Q_TAIL))
		return false;
	*head->lastp = node;
	head->lastp = &node->next;
	return true;
}

void wake_q_add(struct wake_q_head *head, struct task_struct *task)
{
	if (collect(head, task))
		get_task_struct(task);
}

void wake_q_add_safe(struct wake_q_head *head, struct task_struct *task)
{
	if (!collect(head, task))
		put_task_struct(task);
}

void wake_up_q(struct wake_q_head *head)
{
	struct wake_q_node *node = head->first;

	while (node != WAKE_Q_TAIL) {
		struct task_struct *task = container_of(node, struct task_struct, wake_q);

		node = node->next;
		WRITE_ONCE(task->wake_q.next, NULL);
		wake_up_process(task);
		put_task_struct(task);
	}
}

// never reached: a task's count is far from 0 while anyone knows it
void __put_task_struct(struct task_struct *task)
{
}

void __put_task_struct_rcu_cb(struct rcu_head *head)
{
}

// no priorities, one processor
void set_user_nice(struct task_struct *task, long nice)
{
}

void sched_set_fifo(struct task_struct *task)
{
}

void sched_set_fifo_low(struct task_struct *task)
{
}

void sched_set_normal(struct task_struct *task, int nice)
{
}

int set_cpus_allowed_ptr(struct task_struct *task, const struct cpumask *mask)
{
	return 0;
}

// ---- sleeping and waiting a time
// the microseconds left if a signal ended an interruptible sleep, else 0
static unsigned long sleep_at_least(unsigned long microseconds, unsigned int state)
{
	unsigned long end = dk_time_us() + microseconds, now, left = 0;

	while ((now = dk_time_us()) < end) {
		__set_current_state(state);
		lx_sleep_us(min(end - now, LONG_SLEEP_US));
		if (state == TASK_INTERRUPTIBLE && signal_pending(derp_current_task)) {
			now = dk_time_us();
			left = now < end ? end - now : 0;
			break;
		}
	}
	__set_current_state(TASK_RUNNING);
	return left;
}

void msleep(unsigned int milliseconds)
{
	sleep_at_least((unsigned long)milliseconds * 1000, TASK_UNINTERRUPTIBLE);
}

unsigned long msleep_interruptible(unsigned int milliseconds)
{
	return DIV_ROUND_UP(sleep_at_least((unsigned long)milliseconds * 1000, TASK_INTERRUPTIBLE), 1000);
}

// below this, a switch to another thread and back costs more than the wait
#define BUSY_BELOW_US 20

void usleep_range_state(unsigned long min, unsigned long max, unsigned int state)
{
	if (min < BUSY_BELOW_US) {
		dk_delay_us(min);
		lx_tick();
	} else {
		sleep_at_least(min, state);
	}
}

void __udelay(unsigned long microseconds)
{
	dk_delay_us(microseconds);
	lx_tick();
}

void __const_udelay(unsigned long loops)
{
	// udelay(n) with a constant n passes n * 0x10c7
	__udelay(DIV_ROUND_UP(loops, 0x10c7));
}

int io_schedule_prepare(void)
{
	return 0;
}

void io_schedule_finish(int token)
{
}
