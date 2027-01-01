// The memory of programs as drivers use it. A program that calls a DRM driver gets an `mm_struct` (`current->mm`). It
// has no areas: its pages are DerpOS's (src/process/mm.rs), which is asked for them (`hmm_range_fault`), copies to
// and from them (`kthread_use_mm`) and tells Linux's mmu notifiers before they go. DerpOS's process lock is the
// `mmap_lock` that keeps the memory map still; the rwsem in the `mm_struct` only serves the drivers among each other.
#include <linux/hmm.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/mmu_notifier.h>
#include <linux/module.h>
#include <linux/sched/mm.h>
#include <linux/slab.h>
#include "derp.h"
#include "gpu.h"
#include "../emul/lx_sched.h"

// an `mm_struct` without areas, with its one user and one reference
struct mm_struct *lx_mm_new(void)
{
	struct mm_struct *mm = kzalloc(sizeof(*mm), GFP_KERNEL);

	if (!mm)
		return NULL;
	atomic_set(&mm->mm_users, 1);
	atomic_set(&mm->mm_count, 1);
	init_rwsem(&mm->mmap_lock);
	spin_lock_init(&mm->page_table_lock);
	return mm;
}
EXPORT_SYMBOL(lx_mm_new);

int lx_mm_adopt(void)
{
	struct mm_struct *mm;
	int refused;

	if (current->flags & PF_KTHREAD)
		return 0;
	mm = (struct mm_struct *)dk_mm_current();
	if (mm) {
		// another thread made it since this one came in
		current->mm = current->active_mm = mm;
		return 0;
	}
	mm = lx_mm_new();
	if (!mm)
		return -ENOMEM;
	LX_ACROSS(refused, dk_mm_set((unsigned long)mm));
	if (refused) {
		// another thread was first; or DerpOS's own callers, which have no program
		kfree(mm);
		mm = (struct mm_struct *)dk_mm_current();
		if (!mm)
			return 0;
	}
	current->mm = current->active_mm = mm;
	return 0;
}

// the last user is gone (`mmput`)
void mmput(struct mm_struct *mm)
{
	if (atomic_dec_and_test(&mm->mm_users)) {
		mmu_notifier_release(mm);
		mmdrop(mm);
	}
}
EXPORT_SYMBOL(mmput);

// the last reference is gone (`mmdrop`)
void __mmdrop(struct mm_struct *mm)
{
	mmu_notifier_subscriptions_destroy(mm);
	kfree(mm);
}
EXPORT_SYMBOL(__mmdrop);

// ---- what DerpOS's memory manager says. It holds the program's lock from `start` to `end`.
static void range_of(struct mmu_notifier_range *range, unsigned long mm, unsigned long start, unsigned long end)
{
	mmu_notifier_range_init(range, MMU_NOTIFY_UNMAP, 0, (struct mm_struct *)mm, start, end);
}

void lx_mm_invalidate_start(unsigned long mm, unsigned long start, unsigned long end)
{
	struct mmu_notifier_range range;

	range_of(&range, mm, start, end);
	mmu_notifier_invalidate_range_start(&range);
}

void lx_mm_invalidate_end(unsigned long mm, unsigned long start, unsigned long end)
{
	struct mmu_notifier_range range;

	range_of(&range, mm, start, end);
	mmu_notifier_invalidate_range_end(&range);
}

// the program has ended (or runs another one): everything of it goes, and the program's reference with it. Those who
// hold the `mm_struct` still find no memory behind it.
void lx_mm_gone(unsigned long mm)
{
	struct mm_struct *old = (struct mm_struct *)mm;

	// now, also if a worker still holds the memory: the frames are about to be used again. It invalidates the
	// interval notifiers too.
	mmu_notifier_release(old);
	mmput(old);
}

// ---- a kernel thread that reaches a program's memory. The caller keeps the `mm_struct` (`mmget`).
void kthread_use_mm(struct mm_struct *mm)
{
	WARN_ON_ONCE(!(current->flags & PF_KTHREAD) || current->mm);
	current->mm = current->active_mm = mm;
}
EXPORT_SYMBOL(kthread_use_mm);

void kthread_unuse_mm(struct mm_struct *mm)
{
	WARN_ON_ONCE(current->mm != mm);
	current->mm = current->active_mm = NULL;
}
EXPORT_SYMBOL(kthread_unuse_mm);

// `__mmu_notifier_register` stops all changes of a memory while it adds a notifier, so that the new one does not hear
// the end of an invalidation whose start it missed: here DerpOS's lock of the program, which every change holds
int mm_take_all_locks(struct mm_struct *mm)
{
	struct task_struct *me = derp_current_task;
	int count = __preempt_count;

	dk_mm_lock((unsigned long)mm);
	derp_current_task = me;
	__preempt_count = count;
	return 0;
}

void mm_drop_all_locks(struct mm_struct *mm)
{
	dk_mm_unlock((unsigned long)mm);
}

// ---- the pages of a range, as mm/hmm.c finds them: a page is brought in (the stack grows) if it is asked for with
// HMM_PFN_REQ_FAULT, else only reported. Driver memory has no pages (as PFN mappings). Nothing is held: whoever uses
// the pages follows the range with a notifier, which is told before DerpOS takes one away.
#define PAGES_AT_ONCE 512

static unsigned long as_pfn(unsigned long found)
{
	struct page *page;

	if (!(found & 1))
		return 0;
	page = pfn_to_page(found >> PAGE_SHIFT);
	if (!page_count(page)) {
		memset(page, 0, sizeof(*page));
		set_page_count(page, 1); // the program's own reference
	}
	return (found >> PAGE_SHIFT) | HMM_PFN_VALID | (found & 2 ? HMM_PFN_WRITE : 0);
}

static int fill(struct hmm_range *range, unsigned long *wants)
{
	unsigned long address = range->start, done = 0;
	unsigned long mm = (unsigned long)range->notifier->mm;

	while (address < range->end) {
		unsigned long count = min((range->end - address) >> PAGE_SHIFT, (unsigned long)PAGES_AT_ONCE), i;
		long error;

		if (mmu_interval_check_retry(range->notifier, range->notifier_seq))
			return -EBUSY;
		for (i = 0; i < count; i++) {
			unsigned long flags = (range->hmm_pfns[done + i] & range->pfn_flags_mask) | range->default_flags;

			wants[i] = 0;
			if (flags & HMM_PFN_REQ_FAULT)
				wants[i] = flags & HMM_PFN_REQ_WRITE ? 3 : 1;
		}
		LX_ACROSS(error, dk_mm_pages(mm, address, count, wants, sizeof(struct page)));
		if (error)
			return error;
		for (i = 0; i < count; i++)
			range->hmm_pfns[done + i] = (range->hmm_pfns[done + i] & HMM_PFN_DMA_MAPPED) | as_pfn(wants[i]);
		done += count;
		address += count << PAGE_SHIFT;
		cond_resched();
	}
	return mmu_interval_check_retry(range->notifier, range->notifier_seq) ? -EBUSY : 0;
}

int hmm_range_fault(struct hmm_range *range)
{
	unsigned long *wants;
	int error;
	if (range->start >= range->end || (range->start | range->end) & ~PAGE_MASK)
		return -EINVAL;
	wants = kmalloc_array(PAGES_AT_ONCE, sizeof(*wants), GFP_KERNEL);
	if (!wants)
		return -ENOMEM;
	error = fill(range, wants);
	kfree(wants);
	return error;
}
EXPORT_SYMBOL(hmm_range_fault);
