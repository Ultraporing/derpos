// RCU on one processor without preemption, and the rtnl lock. A reader never sleeps, so no reader is inside its section
// while another thread runs: synchronize_rcu has nothing to wait for. A callback still runs later, from a worker
// thread, so that the caller's own section has ended. SRCU readers may sleep: that is Linux's own srcutiny.c.
#include <linux/rcupdate.h>
#include <linux/rtnetlink.h>
#include <linux/slab.h>
#include <linux/workqueue.h>
#include <linux/srcu.h>
#include <linux/rcupdate_wait.h>
#include <linux/completion.h>
#include "derp.h"

static struct rcu_head *callbacks, **callbacks_end = &callbacks;

struct deferred {
	struct deferred *next;
	void *memory;
};
static struct deferred *to_free;

static void run_callbacks(struct work_struct *work)
{
	struct rcu_head *head = callbacks, *next;
	struct deferred *d = to_free, *later;

	callbacks = NULL;
	callbacks_end = &callbacks;
	to_free = NULL;
	for (; head; head = next) {
		next = head->next;
		head->func(head);
	}
	for (; d; d = later) {
		later = d->next;
		kfree(d->memory);
		kfree(d);
	}
}

static DECLARE_WORK(callback_work, run_callbacks);

void call_rcu(struct rcu_head *head, rcu_callback_t func)
{
	head->func = func;
	head->next = NULL;
	*callbacks_end = head;
	callbacks_end = &head->next;
	schedule_work(&callback_work);
}

// kfree_rcu and kvfree_rcu
void kvfree_call_rcu(struct rcu_head *head, void *memory)
{
	struct deferred *d = kmalloc(sizeof(*d), GFP_ATOMIC);

	if (!d) {
		kfree(memory); // no reader is inside: the caller does not sleep in one
		return;
	}
	d->memory = memory;
	d->next = to_free;
	to_free = d;
	schedule_work(&callback_work);
}

void synchronize_rcu(void)
{
}

void rcu_barrier(void)
{
	flush_work(&callback_work);
}

DEFINE_MUTEX(rtnl_mutex);

void rtnl_lock(void)
{
	mutex_lock(&rtnl_mutex);
}

int rtnl_lock_killable(void)
{
	return mutex_lock_killable(&rtnl_mutex);
}

void rtnl_unlock(void)
{
	mutex_unlock(&rtnl_mutex);
}

int rtnl_trylock(void)
{
	return mutex_trylock(&rtnl_mutex);
}

int rtnl_is_locked(void)
{
	return mutex_is_locked(&rtnl_mutex);
}

// synchronize_srcu waits for this callback
void wakeme_after_rcu(struct rcu_head *head)
{
	complete(&container_of(head, struct rcu_synchronize, head)->completion);
}

// a debug aid of the slab allocator
bool kmem_dump_obj(void *object)
{
	return false;
}
