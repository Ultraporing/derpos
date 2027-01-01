# What the GPU drivers (#321) need beyond emul.ko: lxgpu.ko (before the DRM modules) and derpkms.ko, DerpOS's
# in-kernel display client (after drm.ko and drm_kms_helper.ko).
obj-m := lxgpu.o derpkms.o derpttm.o lxnv.o lxintel.o derpi915.o derpxe.o
ccflags-y := -I$(src)/.. -I$(srctree)
lxgpu-y := core.o gem.o dma.o files.o chardev.o misc.o dma_fence.o dma_resv.o dma_fence_array.o dma_fence_chain.o \
	dma_fence_unwrap.o dma_buf.o sync_file.o list_sort.o scatterlist.o hdmi.o \
	memory.o library.o system.o rtmutex.o cec.o lx_kobject.o lx_uuid.o lx_gcd.o lx_buddy.o fpu.o selftest.o fpu_test.o init.o \
	extra.o tasks.o usermm.o usermap.o platform.o lx_bsearch.o lx_sort.o lx_int_sqrt.o lx_interval_tree.o lx_maple.o lx_deflate.o \
	lx_deftree.o lx_deflate_syms.o lx_dec_lock.o lx_mempool.o lx_configfs_item.o lx_match_cpu.o lx_mipi_dsi.o string_size.o
# as Linux builds its floating point code (CC_FLAGS_FPU)
CFLAGS_fpu_test.o += $(CC_FLAGS_FPU)
CFLAGS_REMOVE_fpu_test.o += $(CC_FLAGS_NO_FPU)
derpkms-y := kms.o kms_test.o
# what NVIDIA's open modules (#328) ask beyond the layer and DRM; loaded only for them (`lxmod nvidia`)
lxnv-y := nv_core.o nv_chrdev.o nv_file.o nv_memory.o nv_pci.o nv_selftest.o nv_init.o
# what only Intel's drivers (#321) ask of the PC; loaded only for them
lxintel-y := intel_init.o intel_x86.o intel_early.o lx_iosf.o lx_notifier.o intel_selftest.o
CFLAGS_intel_selftest.o += -include $(src)/uaccess_lx.h
# i915's and xe's own headers, as their Makefiles find them
i915 := $(srctree)/drivers/gpu/drm/i915
xe := $(srctree)/drivers/gpu/drm/xe
CFLAGS_derpi915.o += -I$(i915) -I$(srctree)/drivers/gpu/drm/i915/gem
CFLAGS_derpxe.o += -I$(xe) -I$(xe)/display/ext -I$(xe)/compat-i915-headers -I$(i915)
# amdgpu's own headers, as its Makefile finds them
amd := $(srctree)/drivers/gpu/drm/amd
CFLAGS_derpttm.o += -I$(amd)/include/asic_reg -I$(amd)/include -I$(amd)/amdgpu -I$(amd)/pm/inc -I$(amd)/acp/include \
	-I$(amd)/display -I$(amd)/display/include -I$(amd)/display/amdgpu_dm -I$(amd)/amdkfd \
	-I$(amd)/display/dc -I$(amd)/display/dc/inc -I$(amd)/display/dc/inc/hw -I$(amd)/display/dmub/inc -I$(amd)/display/modules/inc
