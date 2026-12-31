// The mutex with priority inheritance, which the I2C core uses for its buses. One processor without preemption has no
// priorities to inherit: it is a mutex with its own queue.
#include <linux/rtmutex.h>
#include <linux/sched.h>
#include <linux/wait.h>
#include <linux/module.h>

static DECLARE_WAIT_QUEUE_HEAD(released);

void __rt_mutex_init(struct rt_mutex *lock, const char *name, struct lock_class_key *key)
{
	lock->rtmutex.owner = NULL;
}

int rt_mutex_trylock(struct rt_mutex *lock)
{
	if (lock->rtmutex.owner)
		return 0;
	lock->rtmutex.owner = current;
	return 1;
}

void rt_mutex_lock(struct rt_mutex *lock)
{
	wait_event(released, rt_mutex_trylock(lock));
}

void rt_mutex_unlock(struct rt_mutex *lock)
{
	WARN_ON(lock->rtmutex.owner != current);
	lock->rtmutex.owner = NULL;
	wake_up_all(&released);
}
