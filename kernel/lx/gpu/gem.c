// Memory of GPU buffers: shmem objects as GEM uses them (pages on demand, all of them resident), vmap into DerpOS's
// window, and the allocation helpers DRM uses beyond kmalloc.
#include <linux/file.h>
#include <linux/fs.h>
#include <linux/mm.h>
#include <linux/pagemap.h>
#include <linux/pagevec.h>
#include <linux/shmem_fs.h>
#include <linux/slab.h>
#include <linux/swap.h>
#include <linux/vmalloc.h>
#include <linux/uio.h>
#include <linux/uaccess.h>
#include "derp.h"
#include "gpu.h"

struct shmem {
	struct file file;
	struct inode inode;
	unsigned long account; // the program that pays for the object's memory (dk_charge)
	unsigned long charged; // bytes it pays for
};

// ---- a mapping of the file itself (a dma-buf's, i915): it holds each page it shows until it is gone, also if the
// object drops it meanwhile
static vm_fault_t shmem_fault(struct vm_fault *fault)
{
	struct vm_area_struct *vma = fault->vma;
	struct inode *inode = vma->vm_file->f_inode;
	struct folio *folio;
	struct page *page;

	if (fault->pgoff >= DIV_ROUND_UP(inode->i_size, PAGE_SIZE))
		return VM_FAULT_SIGBUS;
	folio = shmem_read_folio_gfp(inode->i_mapping, fault->pgoff, GFP_KERNEL);
	if (IS_ERR(folio))
		return VM_FAULT_OOM;
	page = folio_page(folio, 0);
	if (xa_err(xa_store(vma->vm_private_data, fault->pgoff, page, GFP_KERNEL))) {
		put_page(page);
		return VM_FAULT_OOM;
	}
	return vmf_insert_pfn(vma, fault->address, page_to_pfn(page));
}

static void shmem_unmapped(struct vm_area_struct *vma)
{
	struct xarray *held = vma->vm_private_data;
	struct page *page;
	unsigned long index;

	xa_for_each(held, index, page)
		put_page(page);
	xa_destroy(held);
	kfree(held);
}

static const struct vm_operations_struct shmem_vm_ops = { .fault = shmem_fault, .close = shmem_unmapped };

static int shmem_mmap(struct file *file, struct vm_area_struct *vma)
{
	struct xarray *held = kmalloc(sizeof(*held), GFP_KERNEL);

	if (!held)
		return -ENOMEM;
	xa_init(held);
	vma->vm_private_data = held;
	vma->vm_ops = &shmem_vm_ops;
	return 0;
}

// i915's PWRITE writes an object that has no pages yet through its file: from a program's memory, or the kernel's
static ssize_t shmem_write_iter(struct kiocb *at, struct iov_iter *from)
{
	struct file *file = at->ki_filp;
	loff_t size = i_size_read(file_inode(file));
	size_t done = 0, count;

	if (!iter_is_ubuf(from) && !(iov_iter_is_kvec(from) && from->nr_segs == 1))
		return -EINVAL;
	if (at->ki_pos < 0 || at->ki_pos > size)
		return -EINVAL;
	count = min_t(u64, iov_iter_count(from), size - at->ki_pos);
	while (done < count) {
		size_t offset = at->ki_pos & ~PAGE_MASK;
		size_t chunk = min(count - done, PAGE_SIZE - offset);
		struct page *page = shmem_read_mapping_page(file->f_mapping, at->ki_pos >> PAGE_SHIFT);
		unsigned long left = 0;

		if (IS_ERR(page))
			return done ? done : PTR_ERR(page);
		if (iter_is_ubuf(from))
			left = copy_from_user(page_address(page) + offset, from->ubuf + from->iov_offset, chunk);
		else
			memcpy(page_address(page) + offset, from->kvec->iov_base + from->iov_offset, chunk);
		put_page(page);
		chunk -= left;
		from->iov_offset += chunk;
		from->count -= chunk;
		at->ki_pos += chunk;
		done += chunk;
		if (left)
			return done ? done : -EFAULT;
	}
	return done;
}

static const struct file_operations shmem_fops = { .mmap = shmem_mmap, .write_iter = shmem_write_iter };
static int shmem_mmap(struct file *file, struct vm_area_struct *vma);

struct file *shmem_file_setup(const char *name, loff_t size, unsigned long flags)
{
	unsigned long account = dk_charge(size);
	struct shmem *own;

	if (account == ~0UL)
		return ERR_PTR(-ENOMEM);
	own = kzalloc(sizeof(*own), GFP_KERNEL);
	if (!own) {
		dk_uncharge(account, size);
		return ERR_PTR(-ENOMEM);
	}
	own->account = account;
	own->charged = size;
	own->inode.i_size = size;
	own->inode.i_mapping = &own->inode.i_data;
	own->inode.i_data.host = &own->inode;
	xa_init(&own->inode.i_data.i_pages);
	own->inode.i_data.gfp_mask = GFP_HIGHUSER;
	own->file.f_inode = &own->inode;
	own->file.f_mapping = &own->inode.i_data;
	own->file.f_op = &shmem_fops;
	file_ref_init(&own->file.f_ref, 1);
	return &own->file;
}

struct file *shmem_file_setup_with_mnt(struct vfsmount *mnt, const char *name, loff_t size, unsigned long flags)
{
	return shmem_file_setup(name, size, flags);
}

// drops the pages `first` to `last` of a mapping
static void drop(struct address_space *mapping, pgoff_t first, pgoff_t last)
{
	struct page *page;
	unsigned long index;

	xa_for_each_range(&mapping->i_pages, index, page, first, last) {
		xa_erase(&mapping->i_pages, index);
		put_page(page);
	}
}

void shmem_truncate_range(struct inode *inode, loff_t start, loff_t end)
{
	drop(inode->i_mapping, start >> PAGE_SHIFT, end < 0 ? ULONG_MAX : end >> PAGE_SHIFT);
}

// the last reference to a file is gone
bool lx_shmem_release(struct file *file)
{
	struct shmem *own = container_of(file, struct shmem, file);

	if (file->f_op != &shmem_fops)
		return false;
	drop(file->f_mapping, 0, ULONG_MAX);
	xa_destroy(&file->f_mapping->i_pages);
	dk_uncharge(own->account, own->charged);
	kfree(own);
	return true;
}

// the object grows: its program pays for the new size
int lx_shmem_resize(struct file *file, loff_t size)
{
	struct shmem *own = container_of(file, struct shmem, file);
	unsigned long account;

	if (file->f_op != &shmem_fops || size < own->inode.i_size)
		return -EOPNOTSUPP;
	account = dk_charge(size);
	if (account == ~0UL)
		return -ENOMEM;
	dk_uncharge(own->account, own->charged);
	own->account = account;
	own->charged = size;
	own->inode.i_size = size;
	return 0;
}
EXPORT_SYMBOL(lx_shmem_resize);

ssize_t lx_shmem_copy(struct file *file, void *data, size_t length, loff_t *at, bool write)
{
	struct inode *inode = file->f_inode;
	size_t done = 0;

	if (file->f_op != &shmem_fops)
		return -EOPNOTSUPP;
	if (write && *at + length > inode->i_size) {
		int error = lx_shmem_resize(file, *at + length);

		if (error)
			return error;
	}
	if (*at >= inode->i_size)
		return 0;
	length = min_t(u64, length, inode->i_size - *at);
	while (done < length) {
		size_t offset = offset_in_page(*at), part = min(length - done, PAGE_SIZE - offset);
		struct folio *folio = shmem_read_folio_gfp(file->f_mapping, *at >> PAGE_SHIFT, GFP_KERNEL);
		void *page;

		if (IS_ERR(folio))
			return done ? done : PTR_ERR(folio);
		page = (void *)page_to_phys(folio_page(folio, 0)) + offset;
		memcpy(write ? page : data + done, write ? data + done : page, part);
		folio_put(folio);
		done += part;
		*at += part;
	}
	return done;
}
EXPORT_SYMBOL(lx_shmem_copy);

// the page `index` of the object, zeroed when new, with a reference for the caller
struct folio *shmem_read_folio_gfp(struct address_space *mapping, pgoff_t index, gfp_t gfp)
{
	struct page *page = xa_load(&mapping->i_pages, index);

	if (!page) {
		page = alloc_page(gfp | __GFP_ZERO);
		if (!page)
			return ERR_PTR(-ENOMEM);
		if (xa_err(xa_store(&mapping->i_pages, index, page, GFP_KERNEL))) {
			__free_page(page);
			return ERR_PTR(-ENOMEM);
		}
	}
	get_page(page);
	return page_folio(page);
}

void __folio_batch_release(struct folio_batch *batch)
{
	unsigned int i;

	for (i = 0; i < batch->nr; i++)
		folio_put(batch->folios[i]);
	batch->nr = 0;
}

// nothing is written back, swapped or reclaimed
bool folio_mark_dirty(struct folio *folio)
{
	return false;
}

void folio_mark_accessed(struct folio *folio)
{
}

void check_move_unevictable_folios(struct folio_batch *batch)
{
}

unsigned long invalidate_mapping_pages(struct address_space *mapping, pgoff_t start, pgoff_t end)
{
	return 0;
}

// ---- vmap: the pages one behind another in DerpOS's window (dk_vmap), visible to all of the kernel
struct mapped {
	struct list_head list;
	unsigned long at;
	unsigned int count;
	struct page **pages;
};

static LIST_HEAD(mappings);

void *vmap(struct page **pages, unsigned int count, unsigned long flags, pgprot_t prot)
{
	struct mapped *m = kzalloc(sizeof(*m), GFP_KERNEL);
	unsigned long *addresses = kvmalloc_array(count, sizeof(*addresses), GFP_KERNEL);
	unsigned int i;

	if (!m || !addresses)
		goto fail;
	m->pages = kvmalloc_array(count, sizeof(*pages), GFP_KERNEL);
	if (!m->pages)
		goto fail;
	for (i = 0; i < count; i++) {
		addresses[i] = page_to_phys(pages[i]) | lx_caching_of(prot);
		m->pages[i] = pages[i];
	}
	m->count = count;
	m->at = dk_vmap(addresses, count);
	kvfree(addresses);
	if (!m->at) {
		kvfree(m->pages);
		kfree(m);
		return NULL;
	}
	list_add(&m->list, &mappings);
	return (void *)m->at;
fail:
	kvfree(addresses);
	kfree(m);
	return NULL;
}

// device memory by its page numbers (i915 maps objects in the card's memory and the aperture this way)
void *vmap_pfn(unsigned long *pfns, unsigned int count, pgprot_t prot)
{
	struct mapped *m = kzalloc(sizeof(*m), GFP_KERNEL);
	unsigned long *addresses = kvmalloc_array(count, sizeof(*addresses), GFP_KERNEL);
	unsigned int i;

	if (!m || !addresses)
		goto fail;
	for (i = 0; i < count; i++) {
		if (dk_set_caching(pfns[i] << PAGE_SHIFT, PAGE_SIZE, lx_caching_of(prot)))
			goto fail;
		addresses[i] = pfns[i] << PAGE_SHIFT | lx_caching_of(prot);
	}
	m->count = count;
	m->at = dk_vmap(addresses, count);
	if (!m->at)
		goto fail;
	kvfree(addresses);
	list_add(&m->list, &mappings);
	return (void *)m->at;
fail:
	kvfree(addresses);
	kfree(m);
	return NULL;
}
EXPORT_SYMBOL(vmap_pfn);

void vunmap(const void *address)
{
	struct mapped *m;

	list_for_each_entry(m, &mappings, list)
		if (m->at == (unsigned long)address) {
			dk_vunmap(m->at, m->count);
			list_del(&m->list);
			kvfree(m->pages);
			kfree(m);
			return;
		}
}

struct page *vmalloc_to_page(const void *address)
{
	struct mapped *m;
	unsigned long at = (unsigned long)address;

	list_for_each_entry(m, &mappings, list)
		if (at >= m->at && (at - m->at) >> PAGE_SHIFT < m->count)
			return m->pages ? m->pages[(at - m->at) >> PAGE_SHIFT] : NULL;
	return virt_to_page(address);
}

// ---- allocation helpers
void *alloc_pages_exact_noprof(size_t size, gfp_t flags)
{
	return dk_alloc(size, PAGE_SIZE);
}

void free_pages_exact(void *memory, size_t size)
{
	dk_free(memory);
}

void *__kmalloc_node_track_caller_noprof(DECL_BUCKET_PARAMS(size, b), gfp_t flags, int node,
					  unsigned long caller)
{
	return __kmalloc_noprof(size, flags);
}

void *krealloc_node_align_noprof(const void *old, size_t size, unsigned long align, gfp_t flags, int node)
{
	size_t before = ksize(old);
	void *memory;

	if (!size) {
		kfree(old);
		return ZERO_SIZE_PTR;
	}
	if (ZERO_OR_NULL_PTR(old))
		before = 0;
	memory = dk_alloc(size, max(align, 16UL)); // zeroed, so __GFP_ZERO holds too
	if (memory && before) {
		memcpy(memory, old, min(before, size));
		kfree(old);
	}
	return memory;
}

const char *kstrdup_const(const char *text, gfp_t flags)
{
	return kstrdup(text, flags);
}

void kfree_const(const void *memory)
{
	kfree(memory);
}

// ---- mappings into programs (gpu/chardev.c has vmf_insert_pfn and pins what could move, so no mapping ever has to be
// taken back).
void unmap_mapping_range(struct address_space *mapping, loff_t const start, loff_t const length, int even_cows)
{
}
