// Cases that once went wrong: flushing a queue many times over while one item still runs, freeing an interrupt whose
// thread was woken but never ran, and killing a tasklet that is in the round being run.
static DECLARE_COMPLETION(release_work);
static DECLARE_COMPLETION(flushes);
static DECLARE_COMPLETION(synchronize_now);
static DECLARE_COMPLETION(free_now);
static DECLARE_COMPLETION(synchronized);
static struct workqueue_struct *flushed_queue;
static bool long_work_done, victim_ran, irq_wanted;
static int early_flushes;

static void long_work(struct work_struct *work)
{
	wait_for_completion(&release_work);
	long_work_done = true;
}

static void short_work(struct work_struct *work)
{
}

static int flusher(void *unused)
{
	flush_workqueue(flushed_queue);
	if (!long_work_done)
		early_flushes++;
	complete(&flushes);
	return 0;
}

// more flushes than there are colours, each of them must wait for the long item
static bool flush_many(void)
{
	static DECLARE_WORK(slow, long_work);
	static DECLARE_WORK(quick, short_work);
	int i;

	flushed_queue = alloc_workqueue("probe-flush", 0, 0);
	queue_work(flushed_queue, &slow);
	msleep(5);
	for (i = 0; i < 80; i++) {
		queue_work(flushed_queue, &quick);
		flush_work(&quick);
		if (IS_ERR(kthread_run(flusher, NULL, "flusher")))
			return false;
		msleep(1);
	}
	if (completion_done(&flushes))
		return false;
	complete(&release_work);
	flush_work(&slow);
	for (i = 0; i < 80; i++)
		if (!wait_for_completion_timeout(&flushes, HZ))
			return false;
	destroy_workqueue(flushed_queue);
	return long_work_done && !early_flushes;
}

static int synchronizer(void *unused)
{
	wait_for_completion(&synchronize_now);
	synchronize_irq(1001);
	complete(&synchronized);
	return 0;
}

static int freer(void *cookie)
{
	wait_for_completion(&free_now);
	free_irq(1001, cookie);
	return 0;
}

// wakes the two above before its thread is woken, so that they run first
static irqreturn_t once(int irq, void *data)
{
	if (irq_wanted)
		return IRQ_NONE;
	irq_wanted = true;
	complete(&synchronize_now);
	complete(&free_now);
	return IRQ_WAKE_THREAD;
}

static irqreturn_t nothing(int irq, void *data)
{
	return IRQ_HANDLED;
}

static bool free_wakes(void)
{
	static int cookie;

	if (IS_ERR(kthread_run(synchronizer, NULL, "synchronizer")) || IS_ERR(kthread_run(freer, &cookie, "freer")))
		return false;
	msleep(5);
	if (request_threaded_irq(1001, once, nothing, 0, "probe-free", &cookie))
		return false;
	return wait_for_completion_timeout(&synchronized, HZ) != 0;
}

static struct tasklet_struct killer, victim;

static void kill_victim(struct tasklet_struct *t)
{
	tasklet_kill(&victim);
}

static void run_victim(struct tasklet_struct *t)
{
	victim_ran = true;
}

static bool killed_stays_dead(void)
{
	tasklet_setup(&killer, kill_victim);
	tasklet_setup(&victim, run_victim);
	// both before this thread sleeps: they are run in one round
	tasklet_schedule(&killer);
	tasklet_schedule(&victim);
	msleep(20);
	tasklet_kill(&killer);
	return !victim_ran;
}

static int thread_runs;

static irqreturn_t counted_run(int irq, void *data)
{
	thread_runs++;
	return IRQ_HANDLED;
}

// no handler of its own, one-shot: it must run as often as its line is polled, not again and again by itself
static bool oneshot_rests(void)
{
	if (request_threaded_irq(1002, NULL, counted_run, IRQF_ONESHOT, "probe-oneshot", &thread_runs))
		return false;
	msleep(100);
	free_irq(1002, &thread_runs);
	return thread_runs > 0 && thread_runs <= 30;
}

static int race_steps(void)
{
	if (!flush_many())
		return 14;
	if (!free_wakes())
		return 15;
	if (!killed_stays_dead())
		return 16;
	if (!oneshot_rests())
		return 17;
	return 0;
}
