// `lxmod nvidia`: checks what lxnv gives NVIDIA's modules, on a machine without a card. Each failure is named.
// `lxmod nvidia card` also opens the card's device files, which starts the card with its firmware.
#include <linux/bitmap.h>
#include <linux/cdev.h>
#include <linux/device.h>
#include <linux/device/class.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/kdev_t.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/pid.h>
#include <linux/proc_fs.h>
#include <linux/screen_info.h>
#include <linux/seq_file.h>
#include <linux/set_memory.h>
#include <linux/slab.h>
#include <linux/stringhash.h>
#include <asm/set_memory.h>
#include "nv.h"

static unsigned int checks, failures;

static void check(bool ok, const char *what)
{
	checks++;
	if (!ok) {
		failures++;
		pr_err("nvidia layer: %s FAILED\n", what);
	}
}

static int opens, releases;

static int test_open(struct inode *inode, struct file *file)
{
	opens += MINOR(inode->i_rdev);
	return 0;
}

static int test_release(struct inode *inode, struct file *file)
{
	releases++;
	return 0;
}

static const struct file_operations test_fops = { .open = test_open, .release = test_release };

static void test_chrdev(void)
{
	static struct cdev cdev;
	struct file *file;
	dev_t dev = 0;

	check(!alloc_chrdev_region(&dev, 0, 4, "derp-test") && MAJOR(dev), "a character device region");
	check(register_chrdev_region(dev, 1, "derp-again") == -EBUSY, "a region that is taken");
	cdev_init(&cdev, &test_fops);
	check(!cdev_add(&cdev, dev, 4), "cdev_add");
	file = lx_chr_open(MKDEV(MAJOR(dev), 3));
	check(!IS_ERR(file) && opens == 3, "open of a character device");
	if (!IS_ERR(file))
		fput(file);
	lx_files_reap();
	check(releases == 1, "release of a character device");
	cdev_del(&cdev);
	check(PTR_ERR(lx_chr_open(dev)) == -ENXIO, "a removed device");
	unregister_chrdev_region(dev, 4);
}

static int test_show(struct seq_file *m, void *unused)
{
	int i;

	for (i = 0; i < 700; i++) // more than a page, so that the buffer grows
		seq_printf(m, "%7d\n", *(int *)m->private);
	return 0;
}

static int test_proc_open(struct inode *inode, struct file *file)
{
	return single_open(file, test_show, pde_data(inode));
}

static const struct proc_ops test_proc = {
	.proc_open = test_proc_open, .proc_read = seq_read, .proc_lseek = seq_lseek, .proc_release = single_release,
};

static void test_proc_tree(void)
{
	static int value = 42;
	struct proc_dir_entry *dir = proc_mkdir_mode("driver/derp-test", 0555, NULL);
	char *text = kzalloc(8192, GFP_KERNEL);
	ssize_t length;

	check(dir && text, "a /proc folder");
	if (!dir || !text)
		return;
	check(proc_create_data("value", 0444, dir, &test_proc, &value) != NULL, "a /proc file");
	length = lx_proc_read("driver/derp-test/value", text, 8192);
	check(length == 5600 && !memcmp(text + 5592, "     42\n", 8), "reading a /proc file");
	check(proc_create_single_data("single", 0444, dir, test_show, &value) != NULL, "a /proc file of one show");
	length = lx_proc_read("driver/derp-test/single", text, 8192);
	check(length == 5600, "reading a /proc file of one show");
	check(!remove_proc_subtree("driver/derp-test", NULL), "remove_proc_subtree");
	check(lx_proc_read("driver/derp-test/value", text, 8192) == -ENOENT, "a removed /proc folder");
	kfree(text);
}

static void test_files(void)
{
	struct file *file = filp_open("/", O_TMPFILE | O_RDWR, 0600);
	char back[16] = "";
	loff_t at = PAGE_SIZE - 4;

	check(!IS_ERR(file), "a file without a name");
	if (IS_ERR(file))
		return;
	check(!vfs_fallocate(file, 0, 0, 3 * PAGE_SIZE), "vfs_fallocate");
	check(kernel_write(file, "across pages", 12, &at) == 12 && at == PAGE_SIZE + 8, "kernel_write");
	at = PAGE_SIZE - 4;
	check(kernel_read(file, back, 12, &at) == 12 && !strcmp(back, "across pages"), "kernel_read");
	filp_close(file, NULL);
	check(PTR_ERR(filp_open("/derp-no-such-file", O_RDONLY, 0)) == -ENOENT, "a file that is not there");
}

static void test_memory(void)
{
	unsigned long address = __get_free_pages(GFP_KERNEL, 1);
	struct page *pages[1];

	check(address && !set_memory_uc(address, 2) && !set_memory_wb(address, 2), "caching attributes");
	check(__virt_addr_valid(address) && !__virt_addr_valid(~0UL >> 1), "virt_addr_valid");
	check(address && pfn_valid(address >> PAGE_SHIFT) && !pfn_valid(1UL << 30), "pfn_valid");
	free_pages(address, 1);
	// no program calls: there is no memory to pin
	check(pin_user_pages(PAGE_SIZE, 1, FOLL_WRITE, pages) == -EFAULT, "pin without a program");
	check(!find_vma(current->mm, 0), "find_vma finds nothing");
}

static void test_long_text(void)
{
	char *word = kzalloc(601, GFP_KERNEL), *text;

	if (word)
		memset(word, 'x', 600);
	text = word ? kasprintf(GFP_KERNEL, "<%s>", word) : NULL;
	check(text && strlen(text) == 602 && text[601] == '>', "a long text is not cut");
	kfree(text);
	kfree(word);
}

static void test_library(void)
{
	static DECLARE_BITMAP(bits, 128);
	struct pid *pid = get_task_pid(current, PIDTYPE_PID);

	bitmap_zero(bits, 128);
	__set_bit(3, bits);
	__bitmap_shift_left(bits, bits, 70, 128);
	check(test_bit(73, bits) && bitmap_weight(bits, 128) == 1, "bitmap shift left");
	__bitmap_shift_right(bits, bits, 73, 128);
	check(test_bit(0, bits) && bitmap_weight(bits, 128) == 1, "bitmap shift right");
	check(full_name_hash(NULL, "nvidia", 6) == full_name_hash(NULL, "nvidia", 6) &&
		      full_name_hash(NULL, "nvidia", 6) != full_name_hash(NULL, "nvidiA", 6), "full_name_hash");
	check(!strcasecmp("NviDIA", "nvidia") && strcasecmp("a", "b") < 0, "strcasecmp");
	check(pid && pid_vnr(pid) == current->pid, "a PID");
	put_pid(pid);
}

static void test_devices(void)
{
	struct class *class = class_create("derp-test");
	struct device *dev;

	check(!IS_ERR(class), "a class");
	if (IS_ERR(class))
		return;
	dev = device_create(class, NULL, MKDEV(200, 1), &checks, "derp%d", 1);
	check(!IS_ERR(dev) && !strcmp(dev_name(dev), "derp1") && dev_get_drvdata(dev) == &checks, "device_create");
	device_destroy(class, MKDEV(200, 1));
	class_destroy(class);
}

void lx_nv_selftest(void)
{
	test_chrdev();
	test_proc_tree();
	test_files();
	test_memory();
	test_library();
	test_long_text();
	test_devices();
	pr_info("nvidia layer: %u of %u checks ok\n", checks - failures, checks);
}

// ---- with a card: NVIDIA's own device numbers (nv.h of the driver: major 195, minor 255 is nvidiactl)
static struct file *open_node(unsigned int minor, const char *name)
{
	struct file *file = lx_chr_open(MKDEV(195, minor));

	if (IS_ERR(file))
		pr_err("nvidia card: open of %s failed with %ld\n", name, PTR_ERR(file));
	else
		pr_info("nvidia card: %s is open\n", name);
	return file;
}

void lx_nv_card_test(void)
{
	struct file *control = open_node(255, "nvidiactl"), *card = open_node(0, "nvidia0");
	char *text = kzalloc(PAGE_SIZE, GFP_KERNEL);

	if (text && lx_proc_read("driver/nvidia/version", text, PAGE_SIZE - 1) > 0)
		pr_info("%s", text);
	kfree(text);
	if (!IS_ERR(card))
		fput(card);
	if (!IS_ERR(control))
		fput(control);
	lx_files_reap();
}
