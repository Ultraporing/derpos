// Between the files of lxgpu.
#pragma once
#include <linux/types.h>

struct file;

bool lx_shmem_release(struct file *file); // frees a shmem file; false: it is none
