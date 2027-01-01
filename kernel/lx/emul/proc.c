// The /proc tree of drivers, kept in memory: DerpOS has no /proc of Linux's, but what drivers put there can be read
// by the layer's tests (lx_proc_read).
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/module.h>
#include <linux/proc_fs.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/uio.h>

struct proc_dir_entry {
	struct list_head list, children;
	struct proc_dir_entry *parent;
	const struct proc_ops *ops; // NULL: a folder or a link
	void *data;
	int (*show)(struct seq_file *, void *); // a file that is one `show`, without `ops`
	const char *link;
	loff_t size;
	kuid_t uid;
	kgid_t gid;
	char name[];
};

// "" and in it the folder "driver", which Linux has from the start
static struct proc_dir_entry *root;

static struct proc_dir_entry *add(const char *name, struct proc_dir_entry *parent);

static struct proc_dir_entry *child(struct proc_dir_entry *dir, const char *name, size_t length)
{
	struct proc_dir_entry *entry;

	list_for_each_entry(entry, &dir->children, list)
		if (strlen(entry->name) == length && !memcmp(entry->name, name, length))
			return entry;
	return NULL;
}

static struct proc_dir_entry *root_folder(void)
{
	if (!root) {
		root = kzalloc(sizeof(*root) + 1, GFP_KERNEL);
		if (root) {
			INIT_LIST_HEAD(&root->children);
			add("driver", root);
		}
	}
	return root;
}

// the folder a name with slashes leads to, and what is left of the name
static struct proc_dir_entry *folder_of(struct proc_dir_entry *dir, const char **name)
{
	const char *slash;

	if (!dir)
		dir = root_folder();
	while (dir && (slash = strchr(*name, '/'))) {
		dir = child(dir, *name, slash - *name);
		*name = slash + 1;
	}
	return dir;
}

static struct proc_dir_entry *add(const char *name, struct proc_dir_entry *parent)
{
	struct proc_dir_entry *entry, *dir = folder_of(parent, &name);
	size_t length = strlen(name);

	if (!dir || !length || child(dir, name, length))
		return NULL;
	entry = kzalloc(struct_size(entry, name, length + 1), GFP_KERNEL);
	if (!entry)
		return NULL;
	memcpy(entry->name, name, length);
	entry->parent = dir;
	INIT_LIST_HEAD(&entry->children);
	list_add_tail(&entry->list, &dir->children);
	return entry;
}

struct proc_dir_entry *proc_mkdir_mode(const char *name, umode_t mode, struct proc_dir_entry *parent)
{
	return add(name, parent);
}
EXPORT_SYMBOL(proc_mkdir_mode);

struct proc_dir_entry *proc_create_data(const char *name, umode_t mode, struct proc_dir_entry *parent,
					const struct proc_ops *ops, void *data)
{
	struct proc_dir_entry *entry = add(name, parent);

	if (entry) {
		entry->ops = ops;
		entry->data = data;
	}
	return entry;
}
EXPORT_SYMBOL(proc_create_data);

struct proc_dir_entry *proc_mkdir(const char *name, struct proc_dir_entry *parent)
{
	return add(name, parent);
}
EXPORT_SYMBOL(proc_mkdir);

struct proc_dir_entry *proc_mkdir_data(const char *name, umode_t mode, struct proc_dir_entry *parent, void *data)
{
	struct proc_dir_entry *entry = add(name, parent);

	if (entry)
		entry->data = data;
	return entry;
}
EXPORT_SYMBOL(proc_mkdir_data);

struct proc_dir_entry *proc_create(const char *name, umode_t mode, struct proc_dir_entry *parent,
				   const struct proc_ops *ops)
{
	return proc_create_data(name, mode, parent, ops, NULL);
}
EXPORT_SYMBOL(proc_create);

struct proc_dir_entry *proc_create_single_data(const char *name, umode_t mode, struct proc_dir_entry *parent,
					       int (*show)(struct seq_file *, void *), void *data)
{
	struct proc_dir_entry *entry = add(name, parent);

	if (entry) {
		entry->show = show;
		entry->data = data;
	}
	return entry;
}
EXPORT_SYMBOL(proc_create_single_data);

void proc_set_size(struct proc_dir_entry *entry, loff_t size)
{
	entry->size = size;
}
EXPORT_SYMBOL(proc_set_size);

void proc_set_user(struct proc_dir_entry *entry, kuid_t uid, kgid_t gid)
{
	entry->uid = uid;
	entry->gid = gid;
}
EXPORT_SYMBOL(proc_set_user);

struct proc_dir_entry *proc_symlink(const char *name, struct proc_dir_entry *parent, const char *to)
{
	struct proc_dir_entry *entry = add(name, parent);

	if (entry) {
		entry->link = kstrdup(to, GFP_KERNEL);
		if (!entry->link) {
			proc_remove(entry);
			return NULL;
		}
	}
	return entry;
}
EXPORT_SYMBOL(proc_symlink);

void proc_remove(struct proc_dir_entry *entry)
{
	struct proc_dir_entry *below, *next;

	if (!entry || entry == root)
		return;
	list_for_each_entry_safe(below, next, &entry->children, list)
		proc_remove(below);
	list_del(&entry->list);
	kfree(entry->link);
	kfree(entry);
}
EXPORT_SYMBOL(proc_remove);

void remove_proc_entry(const char *name, struct proc_dir_entry *parent)
{
	struct proc_dir_entry *dir = folder_of(parent, &name);

	if (dir)
		proc_remove(child(dir, name, strlen(name)));
}
EXPORT_SYMBOL(remove_proc_entry);

int remove_proc_subtree(const char *name, struct proc_dir_entry *parent)
{
	struct proc_dir_entry *entry, *dir = folder_of(parent, &name);

	entry = dir ? child(dir, name, strlen(name)) : NULL;
	if (!entry)
		return -ENOENT;
	proc_remove(entry);
	return 0;
}
EXPORT_SYMBOL(remove_proc_subtree);

// the text of an entry (its path without /proc/); every file the drivers make is a seq_file, read into kernel memory
ssize_t lx_proc_read(const char *path, char *buffer, size_t size)
{
	struct proc_dir_entry *dir = folder_of(NULL, &path), *entry;
	struct kvec into = { .iov_base = buffer, .iov_len = size };
	struct inode *inode = kzalloc(sizeof(*inode), GFP_KERNEL);
	struct file *file = kzalloc(sizeof(*file), GFP_KERNEL);
	struct iov_iter iter;
	struct kiocb iocb = {};
	ssize_t result = -ENOMEM;

	entry = dir ? child(dir, path, strlen(path)) : NULL;
	if (!entry || !(entry->show || (entry->ops && entry->ops->proc_open)))
		result = -ENOENT;
	else if (inode && file)
		result = 0;
	if (!result) {
		inode->i_private = entry->data;
		result = entry->show ? single_open(file, entry->show, entry->data) : entry->ops->proc_open(inode, file);
	}
	if (!result) {
		iocb.ki_filp = file;
		iter = (struct iov_iter){ .iter_type = ITER_KVEC, .data_source = READ, .kvec = &into, .nr_segs = 1,
					  .count = size };
		result = seq_read_iter(&iocb, &iter);
		if (entry->show)
			single_release(inode, file);
		else if (entry->ops->proc_release)
			entry->ops->proc_release(inode, file);
	}
	kfree(file);
	kfree(inode);
	return result;
}
