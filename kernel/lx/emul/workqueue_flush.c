// Waiting for work items: flush_work, and flushing and draining a whole queue (workqueue.c has the rest).
#include <linux/workqueue.h>
#include <linux/sched.h>
#include <linux/wait.h>
#include "lx_sched.h"
#include "workqueue.h"

static LIST_HEAD(waiters);

// the queued instance of `work` is now run by `owner`
void lx_work_taken(struct work_struct *work, void *owner)
{
	struct waiter *waiter;

	list_for_each_entry(waiter, &waiters, list)
		if (waiter->work == work && !waiter->owner)
			waiter->owner = owner;
}

// `owner` is through with an item of `queue`; the item itself may be freed by now
void lx_work_retire(struct workqueue_struct *queue, unsigned int colour, void *owner)
{
	struct waiter *waiter, *next;

	queue->in_flight[colour]--;
	list_for_each_entry_safe(waiter, next, &waiters, list)
		if (waiter->owner == owner) {
			list_del_init(&waiter->list);
			waiter->done = true;
		}
	wake_up_all(&lx_work_done);
}

// a queued item was taken back; what a flush_work has left to wait for is the run under way, if there is one
void lx_work_dropped(struct work_struct *work)
{
	struct waiter *waiter, *next;
	struct worker *w = running(work);

	queue_of(work)->in_flight[*bits(work) >> COLOUR_SHIFT]--;
	list_for_each_entry_safe(waiter, next, &waiters, list)
		if (waiter->work == work && !waiter->owner) {
			waiter->owner = w ? (void *)w : lx_bh_work == work ? BH_OWNER : NULL;
			if (!waiter->owner) {
				list_del_init(&waiter->list);
				waiter->done = true;
			}
		}
}

bool flush_work(struct work_struct *work)
{
	struct waiter waiter = { .work = work };
	struct worker *w;

	if (current_work() == work || lx_bh_work == work)
		return false;
	if (!queued(work)) {
		w = running(work);
		if (!w)
			return false;
		waiter.owner = w;
	}
	list_add_tail(&waiter.list, &waiters);
	wait_event(lx_work_done, waiter.done);
	return true;
}

// the colour of the item the caller itself is, if it is one of `queue`: a flush does not wait for it
static int own_colour(struct workqueue_struct *queue)
{
	struct worker *w;

	list_for_each_entry(w, &lx_workers, list)
		if (w->task == derp_current_task && w->work && w->queue == queue)
			return w->colour;
	return -1;
}

// is nothing left that was queued with `sequence` or before? A colour in use stands for its latest sequence.
static bool flushed(struct workqueue_struct *queue, unsigned long sequence, int own)
{
	int colour;

	for (colour = 0; colour < COLOURS; colour++)
		if (queue->in_flight[colour] > (colour == own) &&
		    queue->sequence - (queue->sequence - colour) % COLOURS <= sequence)
			return false;
	return true;
}

static bool advance(struct workqueue_struct *queue, int own)
{
	int colour = (queue->sequence + 1) % COLOURS;

	if (queue->in_flight[colour] > (colour == own))
		return false;
	queue->sequence++;
	return true;
}

void __flush_workqueue(struct workqueue_struct *queue)
{
	unsigned long sequence = queue->sequence;
	int own = own_colour(queue);

	// what is queued from here on gets a new colour and is not waited for
	wait_event(lx_work_done, queue->sequence != sequence || advance(queue, own));
	wait_event(lx_work_done, flushed(queue, sequence, own));
}

void drain_workqueue(struct workqueue_struct *queue)
{
	do
		__flush_workqueue(queue);
	while (!flushed(queue, queue->sequence, own_colour(queue)));
}
