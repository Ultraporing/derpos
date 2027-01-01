# What the GPU drivers (#321) need beyond emul.ko: lxgpu.ko (before the DRM modules) and derpkms.ko, DerpOS's
# in-kernel display client (after drm.ko and drm_kms_helper.ko).
obj-m := lxgpu.o derpkms.o derpttm.o lxnv.o
ccflags-y := -I$(src)/.. -I$(srctree)
lxgpu-y := core.o gem.o dma.o files.o chardev.o misc.o dma_fence.o dma_resv.o dma_fence_array.o dma_fence_chain.o \
	dma_fence_unwrap.o dma_buf.o sync_file.o list_sort.o scatterlist.o hdmi.o \
	memory.o library.o system.o rtmutex.o cec.o lx_kobject.o lx_uuid.o lx_gcd.o lx_buddy.o fpu.o selftest.o fpu_test.o init.o
# as Linux builds its floating point code (CC_FLAGS_FPU)
CFLAGS_fpu_test.o += $(CC_FLAGS_FPU)
CFLAGS_REMOVE_fpu_test.o += $(CC_FLAGS_NO_FPU)
derpkms-y := kms.o kms_test.o
# what NVIDIA's open modules (#328) ask beyond the layer and DRM; loaded only for them (`lxmod nvidia`)
lxnv-y := nv_core.o nv_chrdev.o nv_file.o nv_memory.o nv_pci.o nv_selftest.o nv_init.o
# amdgpu's own headers, as its Makefile finds them
amd := $(srctree)/drivers/gpu/drm/amd
CFLAGS_derpttm.o += -I$(amd)/include/asic_reg -I$(amd)/include -I$(amd)/amdgpu -I$(amd)/pm/inc -I$(amd)/acp/include \
	-I$(amd)/display -I$(amd)/display/include -I$(amd)/display/amdgpu_dm -I$(amd)/amdkfd \
	-I$(amd)/display/dc -I$(amd)/display/dc/inc -I$(amd)/display/dc/inc/hw -I$(amd)/display/dmub/inc -I$(amd)/display/modules/inc
