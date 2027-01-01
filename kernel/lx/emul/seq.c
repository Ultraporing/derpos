// Linux's seq_file for files that are one `show` (single_open), which is how drivers print their /proc entries.
#include <linux/fs.h>
#include <linux/mm.h>
#include <linux/seq_file.h>
#include <linux/slab.h>
#include <linux/uaccess.h>
#include <linux/uio.h>

struct single {
	struct seq_file file;
	int (*show)(struct seq_file *file, void *data);
	bool shown;
};

#define SEQ_MAX (1UL << 20)

int single_open(struct file *file, int (*show)(struct seq_file *, void *), void *data)
{
	struct single *own = kzalloc(sizeof(*own), GFP_KERNEL);

	if (!own)
		return -ENOMEM;
	mutex_init(&own->file.lock);
	own->file.file = file;
	own->file.private = data;
	own->show = show;
	file->private_data = &own->file;
	return 0;
}

int single_release(struct inode *inode, struct file *file)
{
	struct single *own = container_of(file->private_data, struct single, file);

	kvfree(own->file.buf);
	kfree(own);
	return 0;
}

// the whole text, made once per open (and again after a seek to the start); a larger buffer until it fits
static int fill(struct seq_file *m)
{
	struct single *own = container_of(m, struct single, file);
	size_t size;

	if (own->shown)
		return 0;
	for (size = PAGE_SIZE; size <= SEQ_MAX; size *= 2) {
		int error;

		kvfree(m->buf);
		m->buf = kvmalloc(size, GFP_KERNEL);
		if (!m->buf)
			return -ENOMEM;
		m->size = size;
		m->count = 0;
		error = own->show(m, NULL);
		if (error < 0)
			return error;
		if (m->count < size) {
			own->shown = true;
			return 0;
		}
	}
	return -ENOMEM;
}

ssize_t seq_read(struct file *file, char __user *buffer, size_t size, loff_t *offset)
{
	struct seq_file *m = file->private_data;
	ssize_t count = 0;
	int error;

	mutex_lock(&m->lock);
	if (!*offset)
		container_of(m, struct single, file)->shown = false;
	error = fill(m);
	if (!error && *offset >= 0 && *offset < m->count) {
		count = min_t(size_t, size, m->count - *offset);
		if (copy_to_user(buffer, m->buf + *offset, count))
			error = -EFAULT;
		else
			*offset += count;
	}
	mutex_unlock(&m->lock);
	return error ? error : count;
}

// into kernel buffers only, which is all a driver reads a file with
ssize_t seq_read_iter(struct kiocb *iocb, struct iov_iter *iter)
{
	struct seq_file *m = iocb->ki_filp->private_data;
	ssize_t done = 0;
	unsigned long segment;
	int error;

	if (!iov_iter_is_kvec(iter))
		return -EINVAL;
	mutex_lock(&m->lock);
	error = fill(m);
	for (segment = 0; !error && segment < iter->nr_segs && iocb->ki_pos < m->count; segment++) {
		size_t count = min3(iter->kvec[segment].iov_len, (size_t)(m->count - iocb->ki_pos), iter->count);

		memcpy(iter->kvec[segment].iov_base, m->buf + iocb->ki_pos, count);
		iocb->ki_pos += count;
		iter->count -= count;
		done += count;
	}
	mutex_unlock(&m->lock);
	return error ? error : done;
}

loff_t seq_lseek(struct file *file, loff_t offset, int whence)
{
	if (whence == SEEK_CUR)
		offset += file->f_pos;
	else if (whence != SEEK_SET)
		return -EINVAL;
	if (offset < 0)
		return -EINVAL;
	file->f_pos = offset;
	return offset;
}

void seq_printf(struct seq_file *m, const char *format, ...)
{
	va_list args;
	int length;

	if (m->count >= m->size)
		return;
	va_start(args, format);
	length = vsnprintf(m->buf + m->count, m->size - m->count, format, args);
	va_end(args);
	// cut short: marked full, so that it is made again in a larger buffer
	m->count = length < m->size - m->count ? m->count + length : m->size;
}

int seq_write(struct seq_file *m, const void *data, size_t length)
{
	if (length >= m->size - m->count) {
		m->count = m->size;
		return -1;
	}
	memcpy(m->buf + m->count, data, length);
	m->count += length;
	return 0;
}

void __seq_puts(struct seq_file *m, const char *text)
{
	seq_write(m, text, strlen(text));
}

void seq_putc(struct seq_file *m, char c)
{
	seq_write(m, &c, 1);
}
