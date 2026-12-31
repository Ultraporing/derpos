// DMA mapping of scatter lists: memory is coherent and the device sees physical addresses (no IOMMU).
#include <linux/dma-map-ops.h>
#include <linux/dma-mapping.h>
#include <linux/scatterlist.h>

int dma_map_sgtable(struct device *dev, struct sg_table *table, enum dma_data_direction direction, unsigned long attrs)
{
	struct scatterlist *sg;
	int i;

	for_each_sgtable_sg(table, sg, i) {
		sg->dma_address = sg_phys(sg);
		if (dev->dma_mask && sg->dma_address + sg->length - 1 > *dev->dma_mask)
			return -EIO;
		sg_dma_len(sg) = sg->length;
	}
	table->nents = table->orig_nents;
	return 0;
}

size_t dma_max_mapping_size(struct device *dev)
{
	return SIZE_MAX;
}

bool __dma_need_sync(struct device *dev, dma_addr_t address)
{
	return false;
}

void __dma_sync_sg_for_cpu(struct device *dev, struct scatterlist *sg, int count, enum dma_data_direction direction)
{
}

void __dma_sync_sg_for_device(struct device *dev, struct scatterlist *sg, int count, enum dma_data_direction direction)
{
}

dma_addr_t dma_map_resource(struct device *dev, phys_addr_t address, size_t size, enum dma_data_direction direction,
			    unsigned long attrs)
{
	return address;
}

void dma_unmap_resource(struct device *dev, dma_addr_t address, size_t size, enum dma_data_direction direction,
			unsigned long attrs)
{
}
