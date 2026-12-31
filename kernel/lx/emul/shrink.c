// Shrinkers: caches that give memory back when it runs out. The page and object allocators ask them before they give
// up (a failed allocation is tried once more).
#include <linux/shrinker.h>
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
	shrinking = false;
	return freed;
}
