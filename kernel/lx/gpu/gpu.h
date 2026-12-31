// Between the files of lxgpu.
#pragma once
#include <linux/types.h>

struct file;
struct file_operations;
struct inode;

bool lx_shmem_release(struct file *file); // frees a shmem file; false: it is none
void lx_dma_buf_release(struct file *file); // what d_release does for a dma-buf file; else nothing

extern const struct file_operations *lx_drm_fops;
struct file *lx_file_new(const struct file_operations *fops, struct inode *inode, int flags);
void lx_files_reap(void); // runs the release of the files whose last reference is gone
