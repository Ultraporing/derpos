// that does these itself). On only after `display selftest`. A call acts on the caller's own memory and buffers, with
// the kernel interfaces the drivers use: an interval notifier with `hmm_range_fault` (userptr), a worker with
// `kthread_use_mm` (xe's user fences) and `unmap_mapping_range` (an object that moves). `hello-std dri mm` uses them.
#include <linux/delay.h>
#include <linux/fs.h>
#include <linux/hmm.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mmu_notifier.h>
#include <linux/mutex.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/workqueue.h>
#include <drm/drm_device.h>
#include <drm/drm_drv.h>
#include <drm/drm_file.h>
#include <drm/drm_gem.h>
#include <drm/drm_vma_manager.h>
#include "gpu.h"
#include "kms.h"

#define MOST_PAGES 1024

enum { OP_WATCH = 1, OP_FAULT, OP_STATUS, OP_WRITE, OP_EVICT, OP_COPY, OP_KNOB, OP_REGISTER };

// `hello-std`'s own copy is in userland/linux/std/src/dri/mm.rs
struct lx_mm_test {
	__u32 op;
	__u32 arg;      // FAULT: 1 for writing; WRITE: milliseconds before it; EVICT: the buffer's handle
	__u64 address;
	__u64 length;
	__s64 result;   // what the operation (STATUS: the last write) gave
	__u64 count;    // FAULT: pages that are there; WRITE: the value to write
	__u64 told;     // how often the watched range was invalidated
	__u64 first;    // FAULT: the first word of the first page, read through the page
	__u32 retry;    // has the range changed since the last FAULT?
	__u32 pad;
};

static DEFINE_MUTEX(lock);
static struct mmu_interval_notifier watch;
static bool watching;
static unsigned long watched_end, sequence;
static unsigned long long told;

static bool invalidate(struct mmu_interval_notifier *notifier, const struct mmu_notifier_range *range,
		       unsigned long seq)
{
	mmu_interval_set_seq(notifier, seq);
	told++;
	return true;
}

static const struct mmu_interval_notifier_ops ops = { .invalidate = invalidate };

static long start_watch(struct lx_mm_test *test)
{
	long error;

	if (watching)
		mmu_interval_notifier_remove(&watch);
	watching = false;
	told = 0;
	if (!test->length || (test->address | test->length) & ~PAGE_MASK || test->length > MOST_PAGES * PAGE_SIZE ||
	    !atomic_read(&current->mm->mm_users))
		return -EINVAL;
	error = mmu_interval_notifier_insert(&watch, current->mm, test->address, test->length, &ops);
	watching = !error;
	watched_end = test->address + test->length;
	sequence = watching ? mmu_interval_read_begin(&watch) : 0;
	return error;
}

static long fault(struct lx_mm_test *test)
{
	struct hmm_range range = { .notifier = &watch };
	unsigned long count, i, *pfns;
	long error;

	// the watch is of the memory it was made for
	if (!watching || watch.mm != current->mm)
		return -ENOENT;
	count = (watched_end - watch.interval_tree.start) >> PAGE_SHIFT;
	pfns = kvcalloc(count, sizeof(*pfns), GFP_KERNEL);
	if (!pfns)
		return -ENOMEM;
	range.start = watch.interval_tree.start;
	range.end = watched_end;
	range.hmm_pfns = pfns;
	range.default_flags = HMM_PFN_REQ_FAULT | (test->arg & 1 ? HMM_PFN_REQ_WRITE : 0);
	range.notifier_seq = sequence = mmu_interval_read_begin(&watch);
	mmap_read_lock(current->mm);
	error = hmm_range_fault(&range);
	mmap_read_unlock(current->mm);
	test->count = 0;
	for (i = 0; !error && i < count; i++)
		test->count += !!(pfns[i] & HMM_PFN_VALID);
	if (!error && pfns[0] & HMM_PFN_VALID)
		test->first = *(u64 *)page_address(hmm_pfn_to_page(pfns[0]));
	kvfree(pfns);
	return error;
}

static struct {
	struct delayed_work work;
	struct mm_struct *mm;
	u64 __user *address;
	u64 value;
	long result;
	bool busy;
} writer;

static void write_later(struct work_struct *work)
{
	kthread_use_mm(writer.mm);
	writer.result = put_user(writer.value, writer.address) ? -EFAULT : 0;
	kthread_unuse_mm(writer.mm);
	mmput(writer.mm);
	writer.busy = false;
}

static long start_write(struct lx_mm_test *test)
{
	if (writer.busy)
		return -EBUSY;
	if (!current->mm || !mmget_not_zero(current->mm))
		return -EINVAL;
	writer.mm = current->mm;
	writer.address = u64_to_user_ptr(test->address);
	writer.value = test->count;
	writer.result = -EINPROGRESS;
	writer.busy = true;
	INIT_DELAYED_WORK(&writer.work, write_later);
	schedule_delayed_work(&writer.work, msecs_to_jiffies(min(test->arg, 5000U)));
	if (test->arg)
		return 0;
	flush_delayed_work(&writer.work);
	return writer.result;
}

static long evict(struct file *file, struct lx_mm_test *test)
{
	struct drm_gem_object *object = drm_gem_object_lookup(file->private_data, test->arg);

	if (!object)
		return -ENOENT;
	// as TTM does before it moves an object
	drm_vma_node_unmap(&object->vma_node, object->dev->anon_inode->i_mapping);
	drm_gem_object_put(object);
	return 0;
}

// what a driver's copy gives of one word; `arg` 1: with page faults disabled
static long copy_word(struct lx_mm_test *test)
{
	u64 word = 0;
	unsigned long left;

	if (test->arg)
		pagefault_disable();
	left = copy_from_user(&word, u64_to_user_ptr(test->address), sizeof(word));
	if (test->arg)
		pagefault_enable();
	test->count = word;
	return left;
}

struct lx_listener {
	struct mmu_notifier notifier;
	int depth, unmatched;
};

static int range_start(struct mmu_notifier *notifier, const struct mmu_notifier_range *range)
{
	container_of(notifier, struct lx_listener, notifier)->depth++;
	return 0;
}

static void range_end(struct mmu_notifier *notifier, const struct mmu_notifier_range *range)
{
	struct lx_listener *listener = container_of(notifier, struct lx_listener, notifier);

	if (listener->depth)
		listener->depth--;
	else
		listener->unmatched++;
}

static const struct mmu_notifier_ops listener_ops = {
	.invalidate_range_start = range_start,
	.invalidate_range_end = range_end,
};

// a notifier is registered and taken off `rounds` times while other threads change the memory: how many ends came
// without their start
static long listen(unsigned int rounds)
{
	struct mm_struct *mm = current->mm;
	long unmatched = 0;
	unsigned int i;

	if (!mm || !atomic_read(&mm->mm_users))
		return -EINVAL;
	for (i = 0; i < min(rounds, 500U); i++) {
		struct lx_listener *listener = kzalloc(sizeof(*listener), GFP_KERNEL);
		int error;

		if (!listener)
			return -ENOMEM;
		listener->notifier.ops = &listener_ops;
		error = mmu_notifier_register(&listener->notifier, mm);
		if (error) {
			kfree(listener);
			return error;
		}
		usleep_range(50, 100);
		unmatched += listener->unmatched;
		mmu_notifier_unregister(&listener->notifier, mm);
		kfree(listener);
	}
	return unmatched;
}

static long mm_test(struct file *file, unsigned int command, unsigned long argument)
{
	struct lx_mm_test __user *user = (void __user *)argument;
	struct lx_mm_test test;

	if (command != _IOWR(LX_TEST_IOCTL_TYPE, 1, struct lx_mm_test))
		return -ENOTTY;
	if (copy_from_user(&test, user, sizeof(test)))
		return -EFAULT;
	// outside the lock: threads of one program run this against each other
	if (test.op == OP_REGISTER) {
		test.result = listen(test.arg);
		return copy_to_user(user, &test, sizeof(test)) ? -EFAULT : 0;
	}
	mutex_lock(&lock);
	switch (test.op) {
	case OP_WATCH:
		test.result = start_watch(&test);
		break;
	case OP_FAULT:
		test.result = fault(&test);
		break;
	case OP_STATUS:
		test.result = writer.result;
		break;
	case OP_WRITE:
		test.result = start_write(&test);
		break;
	case OP_EVICT:
		test.result = evict(file, &test);
		break;
	case OP_COPY:
		test.result = copy_word(&test);
		break;
	case OP_KNOB:
		lx_map_test(min(test.arg, 1000U), test.count);
		test.result = 0;
		break;
	default:
		test.result = -EINVAL;
	}
	test.told = told;
	test.retry = watching && mmu_interval_check_retry(&watch, sequence);
	mutex_unlock(&lock);
	return copy_to_user(user, &test, sizeof(test)) ? -EFAULT : 0;
}

void lx_mm_test_enable(void)
{
	lx_test_ioctl = mm_test;
}
