// What Intel's drivers (#321) ask about programs, and the parts of Linux there are no files for. The `mm_struct` of
// the programs (emul/sched.c) is empty: whatever would follow a program's memory says that it cannot.
#include <linux/anon_inodes.h>
#include <linux/configfs.h>
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/kthread.h>
#include <linux/mm.h>
#include <linux/module.h>
#include <linux/mmu_notifier.h>
#include <linux/hmm.h>
#include <linux/pagemap.h>
#include <linux/perf_event.h>
#include <linux/pid.h>
#include <linux/relay.h>
#include <linux/sched/mm.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/sysctl.h>
#include <linux/utsname.h>
#include "derp.h"
#include "gpu.h"

// ---- the memory of programs: there is none to watch, so nothing that needs it begins
int mmu_interval_notifier_insert(struct mmu_interval_notifier *notifier, struct mm_struct *mm, unsigned long start,
				 unsigned long length, const struct mmu_interval_notifier_ops *ops)
{
	return -EOPNOTSUPP;
}
EXPORT_SYMBOL(mmu_interval_notifier_insert);

// only an inserted notifier is removed or read, and none is ever inserted
void mmu_interval_notifier_remove(struct mmu_interval_notifier *notifier)
{
	WARN_ON_ONCE(1);
}
EXPORT_SYMBOL(mmu_interval_notifier_remove);

unsigned long mmu_interval_read_begin(struct mmu_interval_notifier *notifier)
{
	WARN_ON_ONCE(1);
	return 0;
}
EXPORT_SYMBOL(mmu_interval_read_begin);

void mmu_notifier_synchronize(void)
{
	// no callback is ever running
}
EXPORT_SYMBOL(mmu_notifier_synchronize);

int hmm_range_fault(struct hmm_range *range)
{
	return -EFAULT;
}
EXPORT_SYMBOL(hmm_range_fault);

// NVIDIA's unified memory asks for this one; refused like the one above, so it watches no memory
int __mmu_notifier_register(struct mmu_notifier *subscription, struct mm_struct *mm)
{
	return -EOPNOTSUPP;
}
EXPORT_SYMBOL(__mmu_notifier_register);

// the last user of an address space is gone (mmdrop): it was made with kmalloc
void __mmdrop(struct mm_struct *mm)
{
	kfree(mm);
}
EXPORT_SYMBOL(__mmdrop);

void mmput(struct mm_struct *mm)
{
	WARN_ON_ONCE(mm);
}
EXPORT_SYMBOL(mmput);

void kthread_use_mm(struct mm_struct *mm)
{
	WARN_ON_ONCE(1);
}
EXPORT_SYMBOL(kthread_use_mm);

void kthread_unuse_mm(struct mm_struct *mm)
{
	WARN_ON_ONCE(1);
}
EXPORT_SYMBOL(kthread_unuse_mm);

// ---- who a program is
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

// a task is there only while its program is in a call into the drivers: none is looked up by number
struct task_struct *get_pid_task(struct pid *pid, enum pid_type type)
{
	return NULL;
}
EXPORT_SYMBOL(get_pid_task);

struct new_utsname;
struct uts_namespace init_uts_ns = {
	.name = { .sysname = "Linux", .release = "6.18.67", .version = "DerpOS driver layer", .machine = "x86_64" },
};
EXPORT_SYMBOL(init_uts_ns);

// no module of the system offers a function to another by name (`symbol_get`)
void *__symbol_get(const char *name)
{
	return NULL;
}
EXPORT_SYMBOL(__symbol_get);

// ---- files
// a new file without a name, under a descriptor of the calling program
int anon_inode_getfd(const char *name, const struct file_operations *fops, void *data, int flags)
{
	int fd = get_unused_fd_flags(flags);
	struct file *file;

	if (fd < 0)
		return fd;
	file = anon_inode_getfile(name, fops, data, flags);
	if (IS_ERR(file)) {
		put_unused_fd(fd);
		return PTR_ERR(file);
	}
	fd_install(fd, file);
	return fd;
}
EXPORT_SYMBOL(anon_inode_getfd);

// the file in `*slot` with one more reference, unless it is on its way out
struct file *get_file_active(struct file **slot)
{
	struct file *file = READ_ONCE(*slot);

	return file && file_ref_get(&file->f_ref) ? file : NULL;
}
EXPORT_SYMBOL(get_file_active);

loff_t generic_file_llseek(struct file *file, loff_t offset, int whence)
{
	struct inode *inode = file_inode(file);

	if (whence == SEEK_END)
		offset += i_size_read(inode);
	else if (whence == SEEK_CUR)
		offset += file->f_pos;
	else if (whence != SEEK_SET)
		return -EINVAL;
	if (offset < 0)
		return -EINVAL;
	file->f_pos = offset;
	return offset;
}
EXPORT_SYMBOL(generic_file_llseek);

int single_open_size(struct file *file, int (*show)(struct seq_file *, void *), void *data, size_t size)
{
	char *buffer = kvmalloc(size, GFP_KERNEL_ACCOUNT);
	int error;

	if (!buffer)
		return -ENOMEM;
	error = single_open(file, show, data);
	if (error) {
		kvfree(buffer);
		return error;
	}
	((struct seq_file *)file->private_data)->buf = buffer;
	((struct seq_file *)file->private_data)->size = size;
	return 0;
}
EXPORT_SYMBOL(single_open_size);

// ---- one value as a file (fs/libfs.c); files of debugfs, which is not built, so nothing opens one
struct simple_attr {
	int (*get)(void *, u64 *);
	int (*set)(void *, u64);
	char get_buffer[24], set_buffer[24];
	void *data;
	const char *format;
};

int simple_attr_open(struct inode *inode, struct file *file, int (*get)(void *, u64 *), int (*set)(void *, u64),
		     const char *format)
{
	struct simple_attr *attribute = kzalloc(sizeof(*attribute), GFP_KERNEL);

	if (!attribute)
		return -ENOMEM;
	attribute->get = get;
	attribute->set = set;
	attribute->data = inode->i_private;
	attribute->format = format;
	file->private_data = attribute;
	return 0;
}
EXPORT_SYMBOL(simple_attr_open);

int simple_attr_release(struct inode *inode, struct file *file)
{
	kfree(file->private_data);
	return 0;
}
EXPORT_SYMBOL(simple_attr_release);

ssize_t simple_attr_read(struct file *file, char __user *buffer, size_t length, loff_t *at)
{
	struct simple_attr *attribute = file->private_data;
	size_t size;
	int error;

	if (!attribute->get)
		return -EACCES;
	if (*at == 0) {
		u64 value;

		error = attribute->get(attribute->data, &value);
		if (error)
			return error;
		scnprintf(attribute->get_buffer, sizeof(attribute->get_buffer), attribute->format, value);
	}
	size = strlen(attribute->get_buffer);
	return simple_read_from_buffer(buffer, length, at, attribute->get_buffer, size);
}
EXPORT_SYMBOL(simple_attr_read);

ssize_t simple_attr_write(struct file *file, const char __user *buffer, size_t length, loff_t *at)
{
	struct simple_attr *attribute = file->private_data;
	unsigned long long value;
	size_t size = min(sizeof(attribute->set_buffer) - 1, length);
	int error;

	if (!attribute->set)
		return -EACCES;
	if (_copy_from_user(attribute->set_buffer, buffer, size))
		return -EFAULT;
	attribute->set_buffer[size] = 0;
	error = kstrtoull(attribute->set_buffer, 0, &value);
	if (!error)
		error = attribute->set(attribute->data, value);
	return error ? error : length;
}
EXPORT_SYMBOL(simple_attr_write);

// ---- relay channels (the log of the GPU's microcontroller) are files of debugfs, which is not there
struct rchan *relay_open(const char *base_name, struct dentry *parent, size_t size, size_t count,
			 const struct rchan_callbacks *callbacks, void *data)
{
	return NULL;
}
EXPORT_SYMBOL(relay_open);

void relay_close(struct rchan *channel)
{
}
EXPORT_SYMBOL(relay_close);

void relay_flush(struct rchan *channel)
{
}
EXPORT_SYMBOL(relay_flush);

size_t relay_switch_subbuf(struct rchan_buf *buffer, size_t length)
{
	return 0; // nothing of it was taken
}
EXPORT_SYMBOL(relay_switch_subbuf);

int relay_buf_full(struct rchan_buf *buffer)
{
	return 1; // and nothing more fits
}
EXPORT_SYMBOL(relay_buf_full);

// ---- settings under /proc/sys and configfs: there are neither, so the values keep their defaults and nobody makes a
// directory. The tables are taken as Linux takes them while nothing mounts them.
const int sysctl_vals[] = { 0, 1, 2, 3, 4, 100, 200, 1000, 3000, INT_MAX, 65535, -1 };
EXPORT_SYMBOL(sysctl_vals);

struct ctl_table_header *register_sysctl_sz(const char *path, const struct ctl_table *table, size_t size)
{
	struct ctl_table_header *header = kzalloc(sizeof(*header), GFP_KERNEL);

	if (header)
		header->ctl_table_arg = table;
	return header;
}
EXPORT_SYMBOL(register_sysctl_sz);

void unregister_sysctl_table(struct ctl_table_header *header)
{
	kfree(header);
}
EXPORT_SYMBOL(unregister_sysctl_table);

int proc_dointvec_minmax(const struct ctl_table *table, int write, void *buffer, size_t *length, loff_t *at)
{
	return -EOPNOTSUPP;
}
EXPORT_SYMBOL(proc_dointvec_minmax);

int configfs_register_subsystem(struct configfs_subsystem *subsystem)
{
	struct config_item *item = &subsystem->su_group.cg_item;

	if (!item->ci_name)
		item->ci_name = item->ci_namebuf;
	mutex_init(&subsystem->su_mutex);
	return 0;
}
EXPORT_SYMBOL(configfs_register_subsystem);

void configfs_unregister_subsystem(struct configfs_subsystem *subsystem)
{
}
EXPORT_SYMBOL(configfs_unregister_subsystem);

// the text of a perf event's file, as Linux writes it (there is no perf here that reads one)
ssize_t perf_event_sysfs_show(struct device *dev, struct device_attribute *attribute, char *page)
{
	struct perf_pmu_events_attr *events = container_of(attribute, struct perf_pmu_events_attr, attr);

	return events->event_str ? sprintf(page, "%s\n", events->event_str)
				 : sprintf(page, "event=0x%02llx\n", events->id);
}
EXPORT_SYMBOL(perf_event_sysfs_show);
