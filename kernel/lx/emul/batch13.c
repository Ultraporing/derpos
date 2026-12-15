// Batch 13: DIM, TLS offload, scatter lists, auxiliary bus, radix trees (on the xarray), PTP classification and the
// devlink message and parameter calls. "Not there" answers for what DerpOS has no use for.
#include <linux/module.h>
#include <linux/dim.h>
#include <linux/dma-mapping.h>
#include <linux/scatterlist.h>
#include <linux/radix-tree.h>
#include <linux/xarray.h>
#include <linux/skbuff.h>
#include <linux/slab.h>
#include <linux/pci.h>
#include "derp.h"

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

LX(struct dim_cq_moder, net_dim_get_rx_moderation, (u8 cq_period_mode, int ix)) { struct dim_cq_moder m = { .usec = 8, .pkts = 32, .cq_period_mode = cq_period_mode }; return m; }
LX(struct dim_cq_moder, net_dim_get_tx_moderation, (u8 cq_period_mode, int ix)) { struct dim_cq_moder m = { .usec = 8, .pkts = 32, .cq_period_mode = cq_period_mode }; return m; }

LX(struct sk_buff *, tls_validate_xmit_skb, (void *sk, void *dev, struct sk_buff *skb)) { return skb; }
LX(bool, xp_can_alloc, (void *pool, u32 count)) { return false; }
LX(int, ptp_classify_raw, (const struct sk_buff *skb)) { return 0; }

// ---- scatter lists: every entry is mapped as one page
LX(int, dma_map_sg_attrs, (struct device *dev, struct scatterlist *sg, int nents, enum dma_data_direction dir, unsigned long attrs))
{
	struct scatterlist *s;
	int i;

	for_each_sg(sg, s, nents, i) {
		s->dma_address = (dma_addr_t)sg_virt(s);
		sg_dma_len(s) = s->length;
	}
	return nents;
}
LX(void, dma_unmap_sg_attrs, (struct device *dev, struct scatterlist *sg, int nents, enum dma_data_direction dir, unsigned long attrs)) { }

// ---- auxiliary bus and the platform bus: none
LX(int, __auxiliary_driver_register, (void *drv, void *owner, const char *modname)) { return -ENODEV; }
LX(void, auxiliary_driver_unregister, (void *drv)) { }
LX(void *, platform_device_register_full, (const void *info)) { return ERR_PTR(-ENODEV); }
LX(void, platform_device_unregister, (void *pdev)) { }
LX(int, pci_reset_function, (struct pci_dev *dev)) { return -ENOTTY; }
LX(int, phylink_set_fixed_link, (void *pl, const void *state)) { return -EOPNOTSUPP; }
LX(int, usb_cdc_wdm_register, (void *intf, void *ep, int bufsize, int use_ncm, void *manage_power)) { return -ENODEV; }
LX(int, pldmfw_flash_image, (void *context, const void *fw, void *extack)) { return -EOPNOTSUPP; }
LX(bool, pldmfw_op_pci_match_record, (void *context, void *record)) { return false; }

// ---- radix trees are xarrays with another name
LX(void *, radix_tree_lookup, (const struct xarray *root, unsigned long index)) { return xa_load((struct xarray *)root, index); }
LX(int, radix_tree_insert, (struct xarray *root, unsigned long index, void *item))
{
	if (xa_load(root, index))
		return -EEXIST;
	return xa_err(xa_store(root, index, item, GFP_ATOMIC));
}
LX(void *, radix_tree_delete, (struct xarray *root, unsigned long index)) { return xa_erase(root, index); }

// ---- devlink messages and parameters
LX(int, devlink_fmsg_pair_nest_start, (void *fmsg, const char *name)) { return 0; }
LX(int, devlink_fmsg_pair_nest_end, (void *fmsg)) { return 0; }
LX(int, devlink_fmsg_obj_nest_start, (void *fmsg)) { return 0; }
LX(int, devlink_fmsg_obj_nest_end, (void *fmsg)) { return 0; }
LX(int, devlink_fmsg_binary_pair_put, (void *fmsg, const char *name, const void *value, u16 value_len)) { return 0; }
LX(int, devlink_fmsg_u8_pair_put, (void *fmsg, const char *name, u8 value)) { return 0; }
LX(void, devlink_health_reporter_state_update, (void *reporter, int state)) { }
LX(int, devlink_params_register, (void *devlink, const void *params, size_t count)) { return 0; }
LX(int, devlink_info_board_serial_number_put, (void *req, const char *bsn)) { return 0; }
LX(int, devl_param_driverinit_value_get, (void *devlink, u32 id, void *val)) { return -EOPNOTSUPP; }
LX(void, devl_param_driverinit_value_set, (void *devlink, u32 id, int val)) { }
