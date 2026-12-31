// The radix tree behind idr is Linux's own; radix_tree_init runs when the layer starts (irq.c).
#include "lib/radix-tree.c"

// one processor, which never goes away: nothing to tell about it
int __cpuhp_setup_state(enum cpuhp_state state, const char *name, bool invoke, int (*startup)(unsigned int cpu),
			int (*teardown)(unsigned int cpu), bool multi_instance)
{
	return 0;
}
