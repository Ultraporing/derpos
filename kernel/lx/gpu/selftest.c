// `lxmod gpu`: checks what the layer gives the graphics drivers, on a machine without a card. Each failure is named.
#include <linux/device.h>
#include <linux/gfp.h>
#include <linux/gpu_buddy.h>
#include <linux/io.h>
#include <linux/kobject.h>
#include <linux/kstrtox.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/rtmutex.h>
#include <linux/shrinker.h>
#include <linux/slab.h>
#include <linux/vmalloc.h>
#include <asm/fpu/api.h>
#include <asm/processor.h>
#include <asm/set_memory.h>
#include "selftest.h"
#include "../emul/lx_shrink.h"

static unsigned int checks, failures;

static void check(bool ok, const char *what)
{
	checks++;
	if (!ok) {
		failures++;
		pr_err("gpu emulation: %s FAILED\n", what);
	}
}

// ---- devres: actions run newest first, a group releases only its own
static char order[8];
static int ran;

static void note(void *data)
{
	if (ran < (int)sizeof(order) - 1)
		order[ran++] = (long)data;
}

static void test_devres(void)
{
	static struct device dev;
	void *group;

	device_initialize(&dev);
	check(!devm_add_action(&dev, note, (void *)'a'), "devres add");
	group = devres_open_group(&dev, NULL, GFP_KERNEL);
	check(group != NULL, "devres group");
	check(!devm_add_action(&dev, note, (void *)'b'), "devres add");
	check(!devm_add_action(&dev, note, (void *)'c'), "devres add");
	devres_close_group(&dev, group);
	check(!devm_add_action(&dev, note, (void *)'d'), "devres add");
	devres_release_group(&dev, group);
	check(!strcmp(order, "cb"), "devres releases its group, newest first");
	devm_release_action(&dev, note, (void *)'a');
	devm_release_action(&dev, note, (void *)'d');
	check(!strcmp(order, "cbad"), "devres release of one action");
}

// ---- shrinkers
static unsigned long cached = 5;

static unsigned long count_cache(struct shrinker *shrinker, struct shrink_control *control)
{
	return cached ? cached : SHRINK_EMPTY;
}

static unsigned long scan_cache(struct shrinker *shrinker, struct shrink_control *control)
{
	unsigned long freed = min(cached, control->nr_to_scan);

	cached -= freed;
	return freed;
}

static void test_shrinker(void)
{
	struct shrinker *shrinker = shrinker_alloc(0, "selftest");

	if (!shrinker) {
		check(false, "shrinker");
		return;
	}
	shrinker->count_objects = count_cache;
	shrinker->scan_objects = scan_cache;
	shrinker_register(shrinker);
	check(lx_shrink() == 5 && !cached, "shrinker gives its objects back");
	shrinker_free(shrinker);
	cached = 5;
	check(lx_shrink() == 0 && cached == 5, "freed shrinker is not asked");
}

// ---- memory: split blocks, caching attributes, a mapping with one, the facts about the RAM
static void test_memory(void)
{
	struct page *block = alloc_pages(GFP_KERNEL, 2), *pages[2];
	unsigned long total;
	struct sysinfo info;
	u32 *at, *window;
	int i;

	if (!block) {
		check(false, "pages");
		return;
	}
	split_page(block, 2);
	for (i = 0; i < 4; i++)
		check(page_count(block + i) == 1 && compound_head(block + i) == block + i, "split page");
	__free_page(block);
	__free_page(block + 2);
	pages[0] = block + 1;
	pages[1] = block + 3;
	at = page_address(pages[1]);
	at[0] = 0x12345678;
	check(!set_pages_array_wc(pages, 2) && at[0] == 0x12345678, "write-combining pages");
	at[1] = 7;
	window = vmap(pages, 2, VM_MAP, pgprot_writecombine(PAGE_KERNEL));
	check(window && window[1024] == 0x12345678 && window[1025] == 7, "vmap of write-combining pages");
	if (window)
		vunmap(window);
	check(!set_pages_array_uc(pages, 2) && at[0] == 0x12345678, "uncached pages");
	check(!set_pages_array_wb(pages, 2) && at[0] == 0x12345678, "write-back pages");
	__free_page(pages[0]);
	__free_page(pages[1]);
	si_meminfo(&info);
	total = info.totalram;
	check(total > 1000 && info.freeram <= total && totalram_pages() > 1000, "memory counts");
	check(boot_cpu_data.x86_clflush_size >= 32, "processor facts");
}

// ---- the FPU: a sum in double precision, with registers of its own
static void test_fpu(void)
{
	long value;

	kernel_fpu_begin();
	value = lx_fpu_sum(1000);
	kernel_fpu_end();
	check(value == 1643, "FPU");
}

// ---- small things
static int released;

static void release_object(struct kobject *kobj)
{
	released++;
}

static const struct kobj_type object_type = { .release = release_object };

static void test_library(void)
{
	static struct kobject object;
	static struct rt_mutex mutex;
	struct gpu_buddy buddy;
	LIST_HEAD(blocks);
	int number = 0;

	check(!kstrtoint("-12\n", 10, &number) && number == -12, "kstrtoint");
	check(kstrtoint("99999999999", 10, &number) == -ERANGE, "kstrtoint range");
	check(!kobject_init_and_add(&object, &object_type, NULL, "selftest"), "kobject");
	kobject_get(&object);
	kobject_put(&object);
	check(!released, "kobject held");
	kobject_put(&object);
	check(released == 1, "kobject released");
	rt_mutex_init(&mutex);
	rt_mutex_lock(&mutex);
	check(!rt_mutex_trylock(&mutex), "rt_mutex held");
	rt_mutex_unlock(&mutex);
	check(rt_mutex_trylock(&mutex), "rt_mutex free");
	rt_mutex_unlock(&mutex);
	if (gpu_buddy_init(&buddy, SZ_1M, SZ_4K)) {
		check(false, "buddy of device memory");
		return;
	}
	check(!gpu_buddy_alloc_blocks(&buddy, 0, SZ_1M, SZ_64K, SZ_4K, &blocks, 0) && buddy.avail == SZ_1M - SZ_64K,
	      "buddy allocation");
	gpu_buddy_free_list(&buddy, &blocks, 0);
	check(buddy.avail == SZ_1M, "buddy free");
	gpu_buddy_fini(&buddy);
}

// ---- PCI, on the network card of the test machine: the saved configuration comes back
static void test_pci(void)
{
	struct pci_dev *card = pci_get_class(PCI_CLASS_NETWORK_ETHERNET << 8, NULL);
	struct pci_saved_state *state;
	u8 line = 0, now = 0;

	if (!card) {
		pr_info("gpu emulation: no network card, PCI state not tried\n");
		return;
	}
	pci_read_config_byte(card, PCI_INTERRUPT_LINE, &line);
	check(!pci_save_state(card), "PCI save");
	state = pci_store_saved_state(card);
	pci_write_config_byte(card, PCI_INTERRUPT_LINE, line ^ 0x55);
	check(!pci_load_saved_state(card, state), "PCI load");
	pci_restore_state(card);
	pci_read_config_byte(card, PCI_INTERRUPT_LINE, &now);
	check(now == line, "PCI restore");
	kfree(state);
}

void lx_gpu_selftest(void)
{
	checks = 0;
	failures = 0;
	test_devres();
	test_shrinker();
	test_memory();
	test_fpu();
	test_library();
	test_pci();
	pr_info("gpu emulation: %u of %u checks ok\n", checks - failures, checks);
}
