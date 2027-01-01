// Shrinkers: caches that give memory back when it runs out. The page and object allocators ask them before they give
// up (a failed allocation is tried once more).
#include <linux/notifier.h>
#include <linux/oom.h>
#include <linux/shrinker.h>
#include <linux/vmalloc.h>
#include <linux/slab.h>
#include <linux/list.h>
#include "derp.h"
#include "lx_shrink.h"

struct entry {
	struct shrinker shrinker;
	struct list_head list;
};

static LIST_HEAD(registered);
static bool shrinking;

struct shrinker *shrinker_alloc(unsigned int flags, const char *format, ...)
{
	struct entry *entry = dk_alloc(sizeof(*entry), 16);

	if (!entry)
		return NULL;
	INIT_LIST_HEAD(&entry->list);
	entry->shrinker.flags = flags;
	entry->shrinker.seeks = DEFAULT_SEEKS;
	return &entry->shrinker;
}

void shrinker_register(struct shrinker *shrinker)
{
	struct entry *entry = container_of(shrinker, struct entry, shrinker);

	list_add_tail(&entry->list, &registered);
}

void shrinker_free(struct shrinker *shrinker)
{
	struct entry *entry;

	if (!shrinker)
		return;
	entry = container_of(shrinker, struct entry, shrinker);
	list_del_init(&entry->list);
	dk_free(entry);
}

// Drivers that want to be told when memory has run out: out of memory (before Linux would kill a program) and no room
// for mappings. Both are asked when the shrinkers had nothing to give.
static struct notifier_block *oom, *purge;

static int add(struct notifier_block **list, struct notifier_block *block)
{
	block->next = *list;
	*list = block;
	return 0;
}

static int drop(struct notifier_block **list, struct notifier_block *block)
{
	for (; *list; list = &(*list)->next)
		if (*list == block) {
			*list = block->next;
			return 0;
		}
	return -ENOENT;
}

int register_oom_notifier(struct notifier_block *block)
{
	return add(&oom, block);
}

int unregister_oom_notifier(struct notifier_block *block)
{
	return drop(&oom, block);
}

int register_vmap_purge_notifier(struct notifier_block *block)
{
	return add(&purge, block);
}

int unregister_vmap_purge_notifier(struct notifier_block *block)
{
	return drop(&purge, block);
}

static unsigned long tell(struct notifier_block *list)
{
	struct notifier_block *block, *next;
	unsigned long freed = 0;

	for (block = list; block; block = next) {
		next = block->next;
		block->notifier_call(block, 0, &freed);
	}
	return freed;
}

// every shrinker is asked for all it counts; the objects they say they freed
unsigned long lx_shrink(void)
{
	struct entry *entry, *next;
	unsigned long freed = 0;

	// a shrinker that allocates must not come back here, and one that sleeps lets others allocate meanwhile
	if (shrinking)
		return 0;
	shrinking = true;
	list_for_each_entry_safe(entry, next, &registered, list) {
		struct shrink_control control = { .gfp_mask = GFP_KERNEL };
		unsigned long count;

		if (!entry->shrinker.count_objects || !entry->shrinker.scan_objects)
			continue;
		count = entry->shrinker.count_objects(&entry->shrinker, &control);
		if (!count || count == SHRINK_EMPTY)
			continue;
		control.nr_to_scan = count;
		count = entry->shrinker.scan_objects(&entry->shrinker, &control);
		if (count != SHRINK_STOP)
			freed += count;
	}
	if (!freed)
		freed = tell(oom) + tell(purge);
	shrinking = false;

	return freed;
}
