// `lxmod gpu`: checks what the layer gives the graphics drivers, on a machine without a card. Each failure is named.
#include <linux/hmm.h>
#include <linux/mmu_notifier.h>
#include <linux/sched/mm.h>
#include <linux/device.h>
#include <linux/gfp.h>
#include <linux/gpu_buddy.h>
#include <linux/interrupt.h>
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
#include "gpu.h"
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

// a device nobody initialised, as usb.c makes them
static void test_devres_raw(void)
{
	static struct device raw;
	void *memory = devm_kmalloc(&raw, 16, GFP_KERNEL);

	check(memory != NULL && !list_empty(&raw.devres_head), "devres of a zeroed device");
	devm_kfree(&raw, memory);
	check(list_empty(&raw.devres_head), "devres of a zeroed device given back");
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
	test_devres_raw();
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
// on the host bridge, which DerpOS drives no part of: the network card of the machine may be in use
static void test_pci(void)
{
	struct pci_dev *bridge = pci_get_class(PCI_CLASS_BRIDGE_HOST << 8, NULL);
	struct pci_saved_state *state;
	u8 line = 0, now = 0;

	if (!bridge) {
		pr_info("gpu emulation: no host bridge, PCI state not tried\n");
		return;
	}
	pci_read_config_byte(bridge, PCI_INTERRUPT_LINE, &line);
	check(!pci_save_state(bridge), "PCI save");
	state = pci_store_saved_state(bridge);
	pci_write_config_byte(bridge, PCI_INTERRUPT_LINE, line ^ 0x55);
	check(!pci_load_saved_state(bridge, state), "PCI load");
	pci_restore_state(bridge);
	pci_read_config_byte(bridge, PCI_INTERRUPT_LINE, &now);
	check(now == line, "PCI restore");
	kfree(state);
}

// ---- drivers of one function (the host bridge), and the interrupt of a probe that failed
static int probes;
static unsigned int probed_irq;

static irqreturn_t no_interrupt(int irq, void *data)
{
	return IRQ_NONE;
}

static int probe_fails(struct pci_dev *dev, const struct pci_device_id *id)
{
	probes++;
	probed_irq = dev->irq;
	if (devm_request_irq(&dev->dev, dev->irq, no_interrupt, IRQF_SHARED, "selftest", &probed_irq))
		return -EBUSY;
	return -ENODEV;
}

static int probe_takes(struct pci_dev *dev, const struct pci_device_id *id)
{
	probes++;
	return 0;
}

static const struct pci_device_id bridges[] = { { PCI_DEVICE_CLASS(PCI_CLASS_BRIDGE_HOST << 8, 0xffff00) }, {} };
static struct pci_driver refuses = { .name = "selftest-refuses", .id_table = bridges, .probe = probe_fails };
static struct pci_driver takes = { .name = "selftest-takes", .id_table = bridges, .probe = probe_takes };
static struct pci_driver late = { .name = "selftest-late", .id_table = bridges, .probe = probe_takes };

static void test_binding(void)
{
	if (!pci_get_class(PCI_CLASS_BRIDGE_HOST << 8, NULL))
		return;
	check(!pci_register_driver(&refuses) && probes == 1, "PCI probe");
	check(!free_irq(probed_irq, &probed_irq), "a failed probe's interrupt is freed");
	check(!pci_register_driver(&takes) && probes == 2, "PCI probe after a failed one");
	check(!pci_register_driver(&late) && probes == 2, "a bound PCI function is not probed again");
}

// ---- a memory's notifiers, as DerpOS's memory manager calls them (mm.c). No program is behind this one.
static int invalidations, releases;

static bool invalidated(struct mmu_interval_notifier *notifier, const struct mmu_notifier_range *range,
			unsigned long sequence)
{
	mmu_interval_set_seq(notifier, sequence);
	invalidations++;
	return true;
}

static void memory_released(struct mmu_notifier *notifier, struct mm_struct *mm)
{
	releases++;
}

static const struct mmu_interval_notifier_ops interval_ops = { .invalidate = invalidated };
static const struct mmu_notifier_ops classic_ops = { .release = memory_released };

static void test_notifiers(void)
{
	unsigned long base = 0x100000, sequence, pfns[2] = { 0 };
	struct mmu_notifier classic = { .ops = &classic_ops };
	struct mmu_interval_notifier interval;
	struct hmm_range range = { .notifier = &interval, .hmm_pfns = pfns, .default_flags = HMM_PFN_REQ_FAULT };
	struct mm_struct *mm = lx_mm_new();

	invalidations = releases = 0;
	if (!mm || mmu_interval_notifier_insert(&interval, mm, base, 2 * PAGE_SIZE, &interval_ops)) {
		check(false, "an interval notifier");
		return;
	}
	check(!mmu_notifier_register(&classic, mm), "a notifier of the whole memory");
	sequence = mmu_interval_read_begin(&interval);
	lx_mm_invalidate_start((unsigned long)mm, base + 2 * PAGE_SIZE, base + 3 * PAGE_SIZE);
	lx_mm_invalidate_end((unsigned long)mm, base + 2 * PAGE_SIZE, base + 3 * PAGE_SIZE);
	check(!invalidations && !mmu_interval_check_retry(&interval, sequence), "a change beside the range");
	lx_mm_invalidate_start((unsigned long)mm, base + PAGE_SIZE, base + 2 * PAGE_SIZE);
	check(invalidations == 1 && mmu_interval_check_retry(&interval, sequence), "a change of the range");
	lx_mm_invalidate_end((unsigned long)mm, base + PAGE_SIZE, base + 2 * PAGE_SIZE);
	sequence = mmu_interval_read_begin(&interval);
	range.start = base;
	range.end = base + 2 * PAGE_SIZE;
	range.notifier_seq = sequence;
	mmap_read_lock(mm);
	check(hmm_range_fault(&range) == -EFAULT, "no pages without a program");
	mmap_read_unlock(mm);
	mmgrab(mm); // `lx_mm_gone` drops the program's reference
	lx_mm_gone((unsigned long)mm);
	check(invalidations >= 2 && releases == 1 && mmu_interval_check_retry(&interval, sequence),
	      "the end of a memory is heard");
	check(!mmget_not_zero(mm), "an ended memory is not taken up");
	mmu_interval_notifier_remove(&interval);
	mmu_notifier_unregister(&classic, mm);
	mmdrop(mm);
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
	test_binding();
	test_notifiers();
	pr_info("gpu emulation: %u of %u checks ok\n", checks - failures, checks);
}
