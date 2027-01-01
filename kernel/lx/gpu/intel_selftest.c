// `lxmod intel`: checks what the layer gives Intel's graphics drivers, on a machine without a card. Each failure is
// named. Part of lxintel.ko, so that what only it provides can be asked.
#include <linux/anon_inodes.h>
#include <linux/bsearch.h>
#include <linux/configfs.h>
#include <linux/device.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/interval_tree.h>
#include <linux/irq.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/mman.h>
#include <linux/mmu_notifier.h>
#include <linux/sched/mm.h>
#include <linux/uio.h>
#include <linux/notifier.h>
#include <linux/pci.h>
#include <linux/platform_device.h>
#include <linux/shmem_fs.h>
#include <linux/sort.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/vmalloc.h>
#include <linux/zlib.h>
#include <asm/tsc.h>
#include "derp.h"
#include "gpu.h"
#include "intel.h"

static unsigned int checks, failures;

static void check(bool ok, const char *what)
{
	checks++;
	if (!ok) {
		failures++;
		pr_err("intel layer: %s FAILED\n", what);
	}
}

static int by_value(const void *a, const void *b)
{
	return *(const int *)a - *(const int *)b;
}

static void test_library(void)
{
	static int numbers[5] = { 4, 1, 5, 2, 3 };
	static struct interval_tree_node node = { .start = 10, .last = 19 };
	struct rb_root_cached tree = RB_ROOT_CACHED;
	int wanted = 4;
	int *found;

	sort(numbers, 5, sizeof(int), by_value, NULL);
	found = bsearch(&wanted, numbers, 5, sizeof(int), by_value);
	check(found == &numbers[3], "sort and bsearch");
	check(int_sqrt(1000000) == 1000, "int_sqrt");
	check(memcmp("abc", "abd", 3) < 0 && strcspn("abc", "c") == 2 && strspn("aab", "a") == 2, "string helpers");
	interval_tree_insert(&node, &tree);
	check(interval_tree_iter_first(&tree, 15, 30) == &node && !interval_tree_iter_first(&tree, 20, 30),
	      "interval tree");
	interval_tree_remove(&node, &tree);
}

static void test_deflate(void)
{
	static const char text[] = "DerpOS DerpOS DerpOS DerpOS DerpOS DerpOS DerpOS DerpOS";
	z_stream stream = { 0 };
	unsigned char out[64];
	bool ok;

	stream.workspace = vmalloc(zlib_deflate_workspacesize(MAX_WBITS, MAX_MEM_LEVEL));
	ok = stream.workspace && zlib_deflateInit(&stream, Z_DEFAULT_COMPRESSION) == Z_OK;
	if (ok) {
		stream.next_in = text;
		stream.avail_in = sizeof(text);
		stream.next_out = out;
		stream.avail_out = sizeof(out);
		ok = zlib_deflate(&stream, Z_FINISH) == Z_STREAM_END && stream.total_out < sizeof(text) / 2;
		zlib_deflateEnd(&stream);
	}
	check(ok, "zlib compression");
	vfree(stream.workspace);
}

// ---- without a program every access to its memory fails, also the ones Linux would inline
static void test_user(void)
{
	u64 __user *nowhere = (u64 __user *)0x10000;
	u64 value = 1;

	check(__copy_from_user(&value, nowhere, sizeof(value)) == sizeof(value) && !value, "__copy_from_user");
	check(__copy_to_user(nowhere, &value, sizeof(value)) == sizeof(value), "__copy_to_user");
	if (user_access_begin(nowhere, sizeof(value))) {
		unsafe_put_user(value, nowhere, refused);
		user_access_end();
		check(false, "unsafe_put_user without a program");
		return;
refused:
		user_access_end();
	}
	check(__get_user(value, nowhere) == -EFAULT, "__get_user");
	check(mmu_interval_notifier_insert(NULL, NULL, 0, PAGE_SIZE, NULL) == -EOPNOTSUPP,
	      "a program's memory cannot be followed");
}

// ---- the memory a program's task has: there, empty, and followed by nothing, whatever address a program names
static void test_tasks(void)
{
	static const unsigned long hostile[] = { 0, 1, 0x10000, 0x7fffffffe000, 0xffff800000000000, ~0UL };
	struct mm_struct *mm = current->mm;
	bool ok = true;
	unsigned int i;

	check(mm && current->group_leader == current && current->group_leader->mm == mm, "a task has a memory");
	if (!mm)
		return;
	mmgrab(mm);
	mmdrop(mm);
	mmap_read_lock(mm);
	for (i = 0; i < ARRAY_SIZE(hostile); i++)
		ok = ok && !vma_lookup(mm, hostile[i]) && !find_vma(mm, hostile[i]) &&
		     mmu_interval_notifier_insert(NULL, mm, hostile[i], ~0UL, NULL) == -EOPNOTSUPP;
	mmap_read_unlock(mm);
	check(ok, "no address of a program is followed");
	check(!mmget_not_zero(mm), "no worker takes over a program's memory");
}

static void test_limits(void)
{
	static atomic64_t pinned;

	check(lx_pin_visible(&pinned, 200UL << 20, 256UL << 20) && !lx_pin_visible(&pinned, 30UL << 20, 256UL << 20) &&
		      atomic64_read(&pinned) == 200UL << 20,
	      "pins of the card's memory are bounded");
	check(!lx_kms_ready(), "no card node, no display client");
}

// ---- a shmem file written from the kernel and mapped as a program's
static void test_shmem(void)
{
	struct file *file = shmem_file_setup("selftest", 2 * PAGE_SIZE, 0);
	struct file *same;
	loff_t at = PAGE_SIZE - 2;
	long mapping;

	if (IS_ERR(file)) {
		check(false, "shmem file");
		return;
	}
	check(kernel_write(file, "across", 6, &at) == 6 && at == PAGE_SIZE + 4, "kernel_write");
	mapping = lx_file_mmap(file, 2 * PAGE_SIZE, 0, 1);
	check(!IS_ERR_VALUE(mapping), "mapping a shmem file");
	if (!IS_ERR_VALUE(mapping)) {
		const unsigned long *frames = lx_map_frames((void *)mapping);
		const char *second = (const char *)(frames[1] & PAGE_MASK);

		check(frames[0] && frames[1] && !memcmp(second, "ross", 4), "the mapping shows what was written");
		lx_map_close((void *)mapping);
	}
	{
		static char words[] = "write";
		struct kvec kernel = { .iov_base = words, .iov_len = 5 };
		struct kiocb write = { .ki_filp = file, .ki_pos = PAGE_SIZE - 2 };
		struct iov_iter from;
		struct page *second;
		bool ok;

		from = (struct iov_iter){ .iter_type = ITER_KVEC, .data_source = ITER_SOURCE, .kvec = &kernel,
					  .nr_segs = 1, .count = 5 };
		ok = file->f_op->write_iter(&write, &from) == 5;
		second = shmem_read_mapping_page(file->f_mapping, 1);
		check(ok && !IS_ERR(second) && !memcmp(page_address(second), "ite", 3),
		      "writing into a file, as PWRITE does");
		if (!IS_ERR(second))
			put_page(second);
		iov_iter_ubuf(&from, ITER_SOURCE, (void __user *)0x10000, 5);
		write.ki_pos = 0;
		check(file->f_op->write_iter(&write, &from) == -EFAULT, "PWRITE from memory that is not there");
		write.ki_pos = 2 * PAGE_SIZE + 1;
		check(file->f_op->write_iter(&write, &from) == -EINVAL, "PWRITE past the end");
	}
	check(vm_mmap(file, 0, 2 * PAGE_SIZE, PROT_READ, MAP_SHARED, 0) == -EFAULT, "a mapping without a program");
	check(vm_mmap(file, 0x10000, PAGE_SIZE, PROT_READ, MAP_SHARED, 0) == -EINVAL &&
		      vm_mmap(file, 0, PAGE_SIZE, PROT_READ, MAP_PRIVATE, 0) == -EINVAL &&
		      vm_mmap(file, 0, 3 * PAGE_SIZE, PROT_READ, MAP_SHARED, 0) == -EINVAL &&
		      vm_mmap(file, 0, PAGE_SIZE, PROT_READ, MAP_SHARED, 2 * PAGE_SIZE) == -EINVAL &&
		      vm_mmap(file, 0, ~0UL, PROT_READ, MAP_SHARED, 0) == -EINVAL,
	      "mappings a program may not ask for");
	same = file;
	check(get_file_active(&same) == file, "get_file_active");
	fput(file);
	fput(file);
}

static int heard, released;
static void (*really_release)(struct device *dev);

static void count_release(struct device *dev)
{
	released++;
	really_release(dev);
}

static struct platform_device *counted(const char *name, int id)
{
	struct platform_device *pdev = platform_device_alloc(name, id);

	if (pdev) {
		really_release = pdev->dev.release;
		pdev->dev.release = count_release;
	}
	return pdev;
}

static int hear(struct notifier_block *block, unsigned long what, void *data)
{
	heard += what == BUS_NOTIFY_ADD_DEVICE || what == BUS_NOTIFY_DEL_DEVICE;
	return NOTIFY_OK;
}

static void test_devices(void)
{
	static struct notifier_block block = { .notifier_call = hear };
	struct platform_device *pdev;
	int irq;

	heard = 0;
	check(!bus_register_notifier(&platform_bus_type, &block), "bus notifier");
	released = 0;
	pdev = counted("selftest", 3);
	platform_device_put(pdev);
	check(released == 1 && !heard, "an unused device is freed by its last put");
	pdev = counted("selftest", 3);
	check(pdev && !platform_device_add(pdev) && !strcmp(dev_name(&pdev->dev), "selftest.3"), "a platform device");
	platform_device_unregister(pdev);
	check(heard == 2 && released == 2, "the device is heard coming and going, and freed once");
	platform_device_unregister(NULL);
	platform_device_unregister(ERR_PTR(-ENODEV));
	check(!bus_unregister_notifier(&platform_bus_type, &block), "bus notifier removed");
	irq = irq_alloc_desc(0);
	check(irq > 0, "an interrupt number");
	irq_set_chip_and_handler_name(irq, &dummy_irq_chip, handle_simple_irq, "selftest");
	check(!generic_handle_irq(irq), "handing an interrupt on");
	irq_free_descs(irq, 1);
	check(generic_handle_irq(irq) == -EINVAL, "a freed number");
}

static void test_pc(void)
{
	struct pci_dev *bridge = pci_get_class(PCI_CLASS_BRIDGE_HOST << 8, NULL);
	u16 vendor = 0;
	u8 byte = 0;

	check(tsc_khz > 100000, "the processor's clock");
	if (!bridge)
		return;
	check(!pci_bus_read_config_word(bridge->bus, bridge->devfn, PCI_VENDOR_ID, &vendor) &&
		      vendor == bridge->vendor, "configuration of the host bridge");
	check(!pci_bus_read_config_byte(bridge->bus, bridge->devfn, PCI_VENDOR_ID + 1, &byte) && byte == vendor >> 8,
	      "a byte of it");
	pci_dev_put(bridge);
}

void lx_intel_selftest(void)
{
	checks = 0;
	failures = 0;
	test_library();
	test_deflate();
	test_user();
	test_tasks();
	test_limits();
	test_shmem();
	test_devices();
	test_pc();
	pr_info("intel layer: %u of %u checks ok\n", checks - failures, checks);
}
