// The rest of what DRM and virtio import: facts about a machine without firmware display drivers, VGA arbitration or
// I2C, a few string helpers, and what only a program's ioctl would reach.
#include <linux/delay.h>
#include <linux/i2c.h>
#include <linux/kernel.h>
#include <linux/moduleparam.h>
#include <linux/panic.h>
#include <linux/pci.h>
#include <linux/pid.h>
#include <linux/refcount.h>
#include <linux/sched.h>
#include <linux/seq_buf.h>
#include <linux/string_helpers.h>
#include <linux/uio.h>
#include <linux/mm.h>
#include <linux/uaccess.h>
#include <linux/vgaarb.h>
#include <linux/virtio_anchor.h>
#include <video/cmdline.h>
#include <video/nomodeset.h>
#include <asm/fpu/api.h>
#include <asm/pgtable.h>
#include <asm/set_memory.h>

// as drivers/virtio/virtio_anchor.c without a hypervisor that restricts the memory a device reaches
static bool no_restricted_access(struct virtio_device *dev)
{
	return false;
}

bool (*virtio_check_mem_acc_cb)(struct virtio_device *dev) = no_restricted_access;

// the FPU registers belong to DerpOS's threads: the paths that want them are not ours
void kernel_fpu_begin_mask(unsigned int mask)
{
	panic("derp: a driver needs the FPU");
}

void kernel_fpu_end(void)
{
}

// all mappings are write-back, the framebuffer too
pteval_t __default_kernel_pte_mask = ~0;

unsigned long cachemode2protval(enum page_cache_mode mode)
{
	return 0;
}

pgprot_t pgprot_writecombine(pgprot_t prot)
{
	return prot;
}

pgprot_t vm_get_page_prot(vm_flags_t flags)
{
	return __pgprot(0);
}

int set_pages_array_wb(struct page **pages, int count)
{
	return 0;
}

int set_pages_array_wc(struct page **pages, int count)
{
	return 0;
}

bool video_is_primary_device(struct device *dev)
{
	return false;
}

const char *video_get_options(const char *name)
{
	return NULL;
}

bool video_firmware_drivers_only(void)
{
	return false;
}

int vga_get(struct pci_dev *dev, unsigned int resources, int interruptible)
{
	return 0;
}

void vga_put(struct pci_dev *dev, unsigned int resources)
{
}

int i2c_transfer(struct i2c_adapter *adapter, struct i2c_msg *messages, int count)
{
	return -EIO;
}

const struct cpumask *pci_irq_get_affinity(struct pci_dev *dev, int vector)
{
	return NULL;
}

int oops_in_progress;
int overflowuid = 65534;

void panic(const char *format, ...)
{
	pr_emerg("derp: a Linux driver panicked: %s\n", format);
	BUG();
}

pid_t __task_pid_nr_ns(struct task_struct *task, enum pid_type type, struct pid_namespace *ns)
{
	return task->pid;
}

struct task_struct *pid_task(struct pid *pid, enum pid_type type)
{
	return NULL;
}

void put_pid(struct pid *pid)
{
}

u64 nsecs_to_jiffies64(u64 nanoseconds)
{
	return nanoseconds / (NSEC_PER_SEC / HZ);
}

bool refcount_dec_not_one(refcount_t *count)
{
	if (refcount_read(count) == 1)
		return false;
	refcount_dec(count);
	return true;
}

char *strnchr(const char *text, size_t count, int c)
{
	for (; count-- && *text; text++)
		if (*text == (char)c)
			return (char *)text;
	return NULL;
}

void memcpy_and_pad(void *to, size_t to_length, const void *from, size_t count, int pad)
{
	if (to_length > count) {
		memcpy(to, from, count);
		memset(to + count, pad, to_length - count);
	} else {
		memcpy(to, from, to_length);
	}
}

bool sysfs_streq(const char *a, const char *b)
{
	while (*a && *a == *b) {
		a++;
		b++;
	}
	if (*a == *b)
		return true;
	return (!*a && !strcmp(b, "\n")) || (!*b && !strcmp(a, "\n"));
}

long simple_strtol(const char *text, char **end, unsigned int base)
{
	if (*text == '-')
		return -simple_strtoul(text + 1, end, base);
	return simple_strtoul(text, end, base);
}

long strncpy_from_user(char *to, const char __user *from, long count)
{
	return -EFAULT;
}

int seq_buf_printf(struct seq_buf *buffer, const char *format, ...)
{
	return -EOVERFLOW;
}

const struct kernel_param_ops param_ops_ulong = {};

// scatter lists from a program's buffers (extract_iter_to_sg): not reached
void iov_iter_advance(struct iov_iter *iter, size_t bytes)
{
}

ssize_t iov_iter_extract_pages(struct iov_iter *iter, struct page ***pages, size_t max_size, unsigned int max_pages,
			       iov_iter_extraction_t flags, size_t *offset)
{
	return -EFAULT;
}

void unpin_user_page(struct page *page)
{
}

int is_vmalloc_or_module_addr(const void *address)
{
	return 0;
}

char *strndup_user(const char __user *text, long length)
{
	return ERR_PTR(-EFAULT);
}

// called only with a program's pointers, which nothing hands in yet
#define NO_PROGRAMS(name)                            \
	void derp_##name(void) __asm__(#name);       \
	void derp_##name(void)                       \
	{                                            \
		panic("derp: " #name);               \
	}
NO_PROGRAMS(__get_user_4)
NO_PROGRAMS(__put_user_4)
NO_PROGRAMS(__put_user_8)
