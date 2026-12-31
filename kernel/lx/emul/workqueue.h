// What workqueue.c (queuing and running) and workqueue_flush.c (waiting for it) share.
#include <linux/workqueue.h>
#define PENDING 1UL
#define QUEUE_BITS 0x0000ffffffffffc0UL
#define DISABLE_ONE (1UL << 52)
#define DISABLE_BITS (0x3fUL << 52)
#define COLOUR_SHIFT 58
#define COLOURS 64

struct workqueue_struct {
	unsigned int flags;
	int max_active, active;
	unsigned long sequence;          // raised by every flush of the queue; modulo COLOURS the colour of new items
	unsigned int in_flight[COLOURS]; // queued or running, per colour
	char name[24];
} __aligned(64);

struct worker {
	struct list_head list;
	struct work_struct *work; // what it runs
	struct workqueue_struct *queue;
	unsigned int colour;
	struct task_struct *task;
};

// a flush_work: for the instance `owner` runs, or the one still queued (no owner)
struct waiter {
	struct list_head list;
	struct work_struct *work;
	void *owner; // a worker, or BH_OWNER
	bool done;
};

#define BH_OWNER ((void *)&lx_bh_work)

extern struct list_head lx_workers;
extern struct wait_queue_head lx_work_done;
extern struct work_struct *lx_bh_work;

static inline unsigned long *bits(struct work_struct *work)
{
	return (unsigned long *)&work->data;
}

static inline struct workqueue_struct *queue_of(struct work_struct *work)
{
	return (struct workqueue_struct *)(*bits(work) & QUEUE_BITS);
}

static inline bool queued(struct work_struct *work)
{
	return work_pending(work) && !list_empty(&work->entry);
}

static inline struct worker *running(struct work_struct *work)
{
	struct worker *w;

	list_for_each_entry(w, &lx_workers, list)
		if (w->work == work)
			return w;
	return NULL;
}

// workqueue.c tells what becomes of an item
void lx_work_taken(struct work_struct *work, void *owner);
void lx_work_retire(struct workqueue_struct *queue, unsigned int colour, void *owner);
void lx_work_dropped(struct work_struct *work);
