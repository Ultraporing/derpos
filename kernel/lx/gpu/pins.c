// What programs keep pinned through their mappings (chardev.c): pinned memory cannot be moved out of the way, so each
// program gets at most LX_PINS_MOST of it. A program is named by its account (dk_charge); 0 is no program.
#include <linux/list.h>
#include <linux/slab.h>
#include "gpu.h"

struct pins {
	struct list_head list;
	unsigned long account, bytes;
};
static LIST_HEAD(programs);

static struct pins *pins_of(unsigned long account)
{
	struct pins *p;

	list_for_each_entry(p, &programs, list)
		if (p->account == account)
			return p;
	return NULL;
}

bool lx_pin_reserve(unsigned long account, unsigned long bytes)
{
	struct pins *p = pins_of(account);

	if (!account)
		return true;
	if (bytes > LX_PINS_MOST || (p && p->bytes > LX_PINS_MOST - bytes))
		return false;
	if (!p) {
		p = kzalloc(sizeof(*p), GFP_KERNEL);
		if (!p)
			return false;
		p->account = account;
		list_add(&p->list, &programs);
	}
	p->bytes += bytes;
	return true;
}

void lx_pin_release(unsigned long account, unsigned long bytes)
{
	struct pins *p = account ? pins_of(account) : NULL;

	if (!p || WARN_ON(p->bytes < bytes))
		return;
	p->bytes -= bytes;
	if (!p->bytes) {
		list_del(&p->list);
		kfree(p);
	}
}
