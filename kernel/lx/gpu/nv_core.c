// Small things NVIDIA's modules ask of the kernel: the driver core's class devices, printing, time, PIDs, and helpers
// of lib/ that the layer did not have yet.
#include <linux/console.h>
#include <linux/ctype.h>
#include <linux/delay.h>
#include <linux/device.h>
#include <linux/device/class.h>
#include <linux/fs.h>
#include <linux/module.h>
#include <linux/pid.h>
#include <linux/pid_namespace.h>
#include <linux/random.h>
#include <linux/screen_info.h>
#include <linux/slab.h>
#include <linux/smp.h>
#include <linux/stringhash.h>
#include <linux/time.h>
#include <linux/uio.h>
#include <linux/bitmap.h>
#include <linux/cpumask.h>
#include <linux/kdev_t.h>
#include "nv.h"

// ---- printing
int vprintk(const char *format, va_list args)
{
	char *text = kvasprintf(GFP_ATOMIC, format, args);
	int length;

	if (!text)
		return 0;
	length = strlen(text);
	printk("%s", text);
	kfree(text);
	return length;
}
EXPORT_SYMBOL(vprintk);

int dev_printk_emit(int level, const struct device *dev, const char *format, ...)
{
	va_list args;
	char *text;

	va_start(args, format);
	text = kvasprintf(GFP_ATOMIC, format, args);
	va_end(args);
	if (text)
		printk("%s%s: %s", KERN_SOH "6", dev ? dev_name(dev) : "device", text);
	kfree(text);
	return 0;
}
EXPORT_SYMBOL(dev_printk_emit);

// the console is one: a driver that holds it keeps the other drivers' messages out
static DEFINE_MUTEX(console_mutex);

void console_lock(void)
{
	mutex_lock(&console_mutex);
}
EXPORT_SYMBOL(console_lock);

void console_unlock(void)
{
	mutex_unlock(&console_mutex);
}
EXPORT_SYMBOL(console_unlock);

// ---- class devices: what a driver makes so that a node would appear; DerpOS keeps the list
struct made {
	struct list_head list;
	struct device dev;
};

static LIST_HEAD(made_devices);

struct device *device_create(const struct class *cls, struct device *parent, dev_t devt, void *drvdata,
			     const char *format, ...)
{
	struct made *made = kzalloc(sizeof(*made), GFP_KERNEL);
	va_list args;
	const char *name;
	int error;

	if (!made)
		return ERR_PTR(-ENOMEM);
	va_start(args, format);
	name = kvasprintf(GFP_KERNEL, format, args);
	va_end(args);
	if (!name) {
		kfree(made);
		return ERR_PTR(-ENOMEM);
	}
	device_initialize(&made->dev);
	made->dev.kobj.name = name;
	made->dev.devt = devt;
	made->dev.class = cls;
	made->dev.parent = parent;
	made->dev.driver_data = drvdata;
	error = device_add(&made->dev);
	if (error) {
		kfree(name);
		kfree(made);
		return ERR_PTR(error);
	}
	list_add_tail(&made->list, &made_devices);
	return &made->dev;
}
EXPORT_SYMBOL(device_create);

void device_destroy(const struct class *cls, dev_t devt)
{
	struct made *made, *next;

	list_for_each_entry_safe(made, next, &made_devices, list)
		if (made->dev.class == cls && made->dev.devt == devt) {
			list_del(&made->list);
			device_unregister(&made->dev);
			kfree(made->dev.kobj.name);
			kfree(made);
		}
}
EXPORT_SYMBOL(device_destroy);

// probes run inside pci_register_driver: none is left to wait for
void wait_for_device_probe(void)
{
}
EXPORT_SYMBOL(wait_for_device_probe);

// ---- time, random numbers, the one processor
void __ndelay(unsigned long nanoseconds)
{
	dk_delay_us(DIV_ROUND_UP(nanoseconds, 1000));
}
EXPORT_SYMBOL(__ndelay);

void jiffies_to_timespec64(const unsigned long jiffies, struct timespec64 *value)
{
	*value = ns_to_timespec64((u64)jiffies * (NSEC_PER_SEC / HZ));
}
EXPORT_SYMBOL(jiffies_to_timespec64);

// the generator is ready before any driver is loaded
int wait_for_random_bytes(void)
{
	return 0;
}
EXPORT_SYMBOL(wait_for_random_bytes);

void on_each_cpu_cond_mask(smp_cond_func_t wanted, smp_call_func_t func, void *info, bool wait,
			   const struct cpumask *mask)
{
	if (cpumask_test_cpu(0, mask) && (!wanted || wanted(0, info)))
		func(info);
}
EXPORT_SYMBOL(on_each_cpu_cond_mask);

// the last user of an address space is gone (mmdrop): it was made with kmalloc
void __mmdrop(struct mm_struct *mm)
{
	kfree(mm);
}
EXPORT_SYMBOL(__mmdrop);

// ---- PIDs
struct pid_namespace init_pid_ns;
EXPORT_SYMBOL(init_pid_ns);

struct pid *get_task_pid(struct task_struct *task, enum pid_type type)
{
	struct pid *pid = kzalloc(struct_size(pid, numbers, 1), GFP_KERNEL);

	if (!pid)
		return NULL;
	if (!task)
		task = current;
	refcount_set(&pid->count, 1);
	pid->numbers[0].nr = type == PIDTYPE_PID ? task->pid : task->tgid;
	pid->numbers[0].ns = &init_pid_ns;
	return pid;
}
EXPORT_SYMBOL(get_task_pid);

pid_t pid_vnr(struct pid *pid)
{
	return pid ? pid->numbers[0].nr : 0;
}
EXPORT_SYMBOL(pid_vnr);

struct pid_namespace *task_active_pid_ns(struct task_struct *task)
{
	return &init_pid_ns;
}
EXPORT_SYMBOL(task_active_pid_ns);

// ---- the picture the firmware set up, as the boot loader would have told Linux
struct screen_info screen_info;
EXPORT_SYMBOL(screen_info);

void __init lx_nv_screen_init(void)
{
	struct dk_screen screen;

	if (dk_screen(&screen))
		return;
	screen_info.orig_video_isVGA = VIDEO_TYPE_EFI;
	screen_info.lfb_base = screen.base;
	screen_info.ext_lfb_base = screen.base >> 32;
	screen_info.capabilities = VIDEO_CAPABILITY_64BIT_BASE;
	screen_info.lfb_width = screen.width;
	screen_info.lfb_height = screen.height;
	screen_info.lfb_depth = 32;
	screen_info.lfb_linelength = screen.pitch;
	screen_info.lfb_size = screen.pitch * screen.height;
}

// ---- lib/
int memcmp(const void *left, const void *right, size_t length)
{
	const unsigned char *a = left, *b = right;

	for (; length; a++, b++, length--)
		if (*a != *b)
			return *a < *b ? -1 : 1;
	return 0;
}
EXPORT_SYMBOL(memcmp);

int strcasecmp(const char *a, const char *b)
{
	int left, right;

	do {
		left = tolower((unsigned char)*a++);
		right = tolower((unsigned char)*b++);
	} while (left && left == right);
	return left - right;
}
EXPORT_SYMBOL(strcasecmp);

unsigned int full_name_hash(const void *salt, const char *name, unsigned int length)
{
	unsigned long hash = init_name_hash(salt);

	while (length--)
		hash = partial_name_hash((unsigned char)*name++, hash);
	return end_name_hash(hash);
}
EXPORT_SYMBOL(full_name_hash);

// as lib/bitmap.c: from the top down, so that source and destination may be one
void __bitmap_shift_left(unsigned long *dst, const unsigned long *src, unsigned int shift, unsigned int nbits)
{
	int k, limit = BITS_TO_LONGS(nbits), off = shift / BITS_PER_LONG, rem = shift % BITS_PER_LONG;

	for (k = limit - off - 1; k >= 0; --k) {
		unsigned long upper, lower = 0;

		if (rem && k > 0)
			lower = src[k - 1] >> (BITS_PER_LONG - rem);
		upper = src[k] << rem;
		dst[k + off] = lower | upper;
	}
	if (off)
		memset(dst, 0, min(off, limit) * sizeof(unsigned long));
}
EXPORT_SYMBOL(__bitmap_shift_left);

void __bitmap_shift_right(unsigned long *dst, const unsigned long *src, unsigned int shift, unsigned int nbits)
{
	int k, limit = BITS_TO_LONGS(nbits), off = shift / BITS_PER_LONG, rem = shift % BITS_PER_LONG;
	unsigned long mask = BITMAP_LAST_WORD_MASK(nbits);

	for (k = 0; off + k < limit; ++k) {
		unsigned long upper = 0, lower;

		if (rem && off + k + 1 < limit) {
			upper = src[off + k + 1];
			if (off + k + 1 == limit - 1)
				upper &= mask;
			upper <<= BITS_PER_LONG - rem;
		}
		lower = src[off + k];
		if (off + k == limit - 1)
			lower &= mask;
		dst[k] = upper | lower >> rem;
	}
	if (off && limit > k)
		memset(dst + k, 0, (limit - k) * sizeof(unsigned long));
}
EXPORT_SYMBOL(__bitmap_shift_right);

void iov_iter_kvec(struct iov_iter *iter, unsigned int direction, const struct kvec *kvec, unsigned long segments,
		   size_t count)
{
	WARN_ON(direction & ~(READ | WRITE));
	*iter = (struct iov_iter){
		.iter_type = ITER_KVEC,
		.data_source = direction,
		.kvec = kvec,
		.nr_segs = segments,
		.count = count,
	};
}
EXPORT_SYMBOL(iov_iter_kvec);

void address_space_init_once(struct address_space *mapping)
{
	memset(mapping, 0, sizeof(*mapping));
	xa_init_flags(&mapping->i_pages, XA_FLAGS_LOCK_IRQ | XA_FLAGS_ACCOUNT);
	init_rwsem(&mapping->i_mmap_rwsem);
	INIT_LIST_HEAD(&mapping->i_private_list);
	spin_lock_init(&mapping->i_private_lock);
	mapping->i_mmap = RB_ROOT_CACHED;
}
EXPORT_SYMBOL(address_space_init_once);
