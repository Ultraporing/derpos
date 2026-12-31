// HDMI consumer electronics control: Linux's notifiers, so that a display driver can say which connector has which
// address. There is no CEC adapter, so nothing listens.
#include "drivers/media/cec/core/cec-notifier.c"
#include <drm/drm_connector.h>
#include <drm/drm_device.h>
#include <drm/drm_file.h>

// the adapter's part (cec-adap.c, cec-core.c), which the notifiers call only for an adapter that registered: none does
u16 cec_get_edid_phys_addr(const u8 *edid, unsigned int size, unsigned int *offset)
{
	return CEC_PHYS_ADDR_INVALID;
}

void cec_s_phys_addr(struct cec_adapter *adapter, u16 address, bool block)
{
	WARN_ON(adapter);
}

void cec_s_conn_info(struct cec_adapter *adapter, const struct cec_connector_info *info)
{
	WARN_ON(adapter);
}

// cec-adap.c
void cec_fill_conn_info_from_drm(struct cec_connector_info *info, const struct drm_connector *connector)
{
	memset(info, 0, sizeof(*info));
	info->type = CEC_CONNECTOR_TYPE_DRM;
	info->drm.card_no = connector->dev->primary->index;
	info->drm.connector_id = connector->base.id;
}
