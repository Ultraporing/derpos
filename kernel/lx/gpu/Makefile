# What the GPU drivers (#321) need beyond emul.ko: lxgpu.ko (before the DRM modules) and derpkms.ko, DerpOS's
# in-kernel display client (after drm.ko and drm_kms_helper.ko).
obj-m := lxgpu.o derpkms.o
ccflags-y := -I$(src)/.. -I$(srctree)
lxgpu-y := core.o gem.o dma.o files.o chardev.o misc.o dma_fence.o dma_resv.o dma_fence_array.o dma_fence_chain.o \
	dma_fence_unwrap.o dma_buf.o sync_file.o list_sort.o scatterlist.o hdmi.o
derpkms-y := kms.o kms_test.o
