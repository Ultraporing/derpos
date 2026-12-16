// Time, sleeping, interrupts and work queues. One thread: sleeping is waiting, locks are nothing.
#include <linux/delay.h>
#include <linux/interrupt.h>
#include <linux/workqueue.h>
#include <linux/mutex.h>
#include <linux/rtnetlink.h>
#include <linux/jiffies.h>
#include "derp.h"

unsigned long volatile __cacheline_aligned_in_smp jiffies;
int __preempt_count;
enum system_states system_state = SYSTEM_RUNNING;
struct workqueue_struct *system_percpu_wq;

static void tick(void)
{
	jiffies = dk_time_ms() / (1000 / HZ);
}

void msleep(unsigned int milliseconds)
{
	dk_delay_us((unsigned long)milliseconds * 1000);
	tick();
}

unsigned long msleep_interruptible(unsigned int milliseconds)
{
	msleep(milliseconds);
	return 0;
}

void usleep_range_state(unsigned long min, unsigned long max, unsigned int state)
{
	dk_delay_us(min);
	tick();
}

void __udelay(unsigned long microseconds)
{
	dk_delay_us(microseconds);
}

void __const_udelay(unsigned long loops)
{
	// udelay(n) with a constant n passes n * 0x10c7
	dk_delay_us(DIV_ROUND_UP(loops, 0x10c7));
}

int __cond_resched(void)
{
	return 0;
}

void mutex_lock(struct mutex *lock)
{
}

void mutex_unlock(struct mutex *lock)
{
}

void rtnl_lock(void)
{
}

void rtnl_unlock(void)
{
}

void __local_bh_enable_ip(unsigned long ip, unsigned int count)
{
}

// Interrupt handlers are asked on every run; a driver's handler answers IRQ_NONE if its device has nothing.
static struct {
	unsigned int irq;
	irq_handler_t handler;
	void *data;
	bool off;
} handlers[16];

// a disabled interrupt is not asked until it is enabled again
void lx_irq_enable(unsigned int irq, int on)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(handlers); i++)
		if (handlers[i].handler && handlers[i].irq == irq)
			handlers[i].off = !on;
}

int request_threaded_irq(unsigned int irq, irq_handler_t handler, irq_handler_t thread, unsigned long flags,
			 const char *name, void *data)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(handlers); i++)
		if (!handlers[i].handler) {
			handlers[i].irq = irq;
			handlers[i].handler = handler;
			handlers[i].data = data;
			handlers[i].off = false;
			return 0;
		}
	return -EBUSY;
}

const void *free_irq(unsigned int irq, void *data)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(handlers); i++)
		if (handlers[i].irq == irq && handlers[i].data == data)
			handlers[i].handler = NULL;
	return NULL;
}

void synchronize_irq(unsigned int irq)
{
}

static struct {
	struct work_struct *work;
	unsigned long due;
	bool bh; // runs in softirq context in Linux
} queue[32];

static bool enqueue(struct work_struct *work, unsigned long delay, bool bh)
{
	int i, empty = -1;

	for (i = 0; i < ARRAY_SIZE(queue); i++) {
		if (queue[i].work == work)
			return false;
		if (!queue[i].work)
			empty = i;
	}
	if (empty < 0) {
		pr_err("derp: too much queued work\n");
		return false;
	}
	tick();
	queue[empty].work = work;
	queue[empty].due = jiffies + delay;
	queue[empty].bh = bh;
	return true;
}

static bool dequeue(struct work_struct *work)
{
	int i;

	for (i = 0; i < ARRAY_SIZE(queue); i++)
		if (queue[i].work == work) {
			queue[i].work = NULL;
			return true;
		}
	return false;
}

bool queue_work_on(int cpu, struct workqueue_struct *wq, struct work_struct *work)
{
	return enqueue(work, 0, wq == system_bh_wq);
}

bool queue_delayed_work_on(int cpu, struct workqueue_struct *wq, struct delayed_work *work, unsigned long delay)
{
	return enqueue(&work->work, delay, false);
}

bool cancel_work_sync(struct work_struct *work)
{
	return dequeue(work);
}

bool cancel_delayed_work_sync(struct delayed_work *work)
{
	return dequeue(&work->work);
}

// delayed work does not go through a timer here
void delayed_work_timer_fn(struct timer_list *timer)
{
}

// What Linux runs as a bottom half goes on while somebody waits: usbnet stops a device by waiting until its own has
// freed the last buffers. Not from inside itself.
void lx_bh_run(void)
{
	static bool running;
	int i;

	if (running)
		return;
	running = true;
	for (i = 0; i < ARRAY_SIZE(queue); i++) {
		struct work_struct *work = queue[i].work;

		if (work && queue[i].bh) {
			queue[i].work = NULL;
			work->func(work);
		}
	}
	running = false;
}

void lx_run(void)
{
	int i;

	tick();
	for (i = 0; i < ARRAY_SIZE(handlers); i++)
		if (handlers[i].handler && !handlers[i].off)
			handlers[i].handler(handlers[i].irq, handlers[i].data);
	lx_timers_run();
	lx_phy_run();
	lx_tasklets_run();
	lx_netdev_poll();
	lx_usb_run();
	for (i = 0; i < ARRAY_SIZE(queue); i++) {
		struct work_struct *work = queue[i].work;

		if (work && time_after_eq(jiffies, queue[i].due)) {
			queue[i].work = NULL;
			work->func(work);
		}
	}
}
