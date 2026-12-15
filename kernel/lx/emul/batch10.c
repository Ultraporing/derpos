// Batch 10: devlink, phylink, VLAN, routing and neighbour helpers. They answer "not there" (an error pointer, an
// error code, or nothing to do), so a driver that needs them fails its probe cleanly, and one that only uses them
// on the side goes on. phylink and devlink are the next ones to implement for real (see docs/linux-drivers.md).
#include <linux/types.h>
#include <linux/errno.h>
#include <linux/err.h>
#include <linux/string.h>
#include <linux/slab.h>
#include <linux/interrupt.h>
#include "derp.h"

#define LX(ret, name, args) \
	ret derp_##name args __asm__(#name); \
	ret derp_##name args

// ---- phylink and the PHY connect call
LX(void *, phylink_create, (void *config, void *fwnode, int mode, const void *ops)) { return ERR_PTR(-ENODEV); }
LX(void, phylink_destroy, (void *pl)) { }
LX(void, phylink_start, (void *pl)) { }
LX(void, phylink_stop, (void *pl)) { }
LX(int, phylink_connect_phy, (void *pl, void *phy)) { return -ENODEV; }
LX(void, phylink_disconnect_phy, (void *pl)) { }
LX(void *, phy_connect, (void *dev, const char *bus_id, void (*handler)(void *), int interface)) { return ERR_PTR(-ENODEV); }

// ---- devlink
LX(void, devlink_health_report, (void *reporter, const char *msg, void *priv_ctx)) { }
LX(void *, devlink_health_reporter_create, (void *devlink, const void *ops, u64 graceful_period, void *priv)) { return ERR_PTR(-EOPNOTSUPP); }
LX(void, devlink_health_reporter_destroy, (void *reporter)) { }
LX(void *, devlink_health_reporter_priv, (void *reporter)) { return NULL; }
LX(void, devlink_flash_update_status_notify, (void *devlink, const char *status_msg, const char *component, unsigned long done, unsigned long total)) { }
LX(void, devlink_flash_update_timeout_notify, (void *devlink, const char *status_msg, const char *component, unsigned long timeout)) { }
LX(int, devlink_fmsg_u32_pair_put, (void *fmsg, const char *name, u32 value)) { return 0; }
LX(int, devlink_fmsg_string_pair_put, (void *fmsg, const char *name, const char *value)) { return 0; }
LX(int, devl_params_register, (void *devlink, const void *params, size_t count)) { return 0; }
LX(void, devl_params_unregister, (void *devlink, const void *params, size_t count)) { }
LX(void, devlink_params_unregister, (void *devlink, const void *params, size_t count)) { }
LX(int, devlink_port_register_with_ops, (void *devlink, void *port, unsigned int index, const void *ops)) { return 0; }
LX(void, devlink_port_unregister, (void *port)) { }

// ---- VLAN, bridges, routes, neighbours: the stack is DerpOS's own
LX(void *, vlan_dev_real_dev, (const void *dev)) { return NULL; }
LX(u16, vlan_dev_vlan_id, (const void *dev)) { return 0; }
LX(void *, __vlan_find_dev_deep_rcu, (void *dev, __be16 vlan_proto, u16 vlan_id)) { return NULL; }
LX(void *, netdev_master_upper_dev_get_rcu, (void *dev)) { return NULL; }
LX(int, ndo_dflt_bridge_getlink, (void *skb, u32 pid, u32 seq, void *dev, u16 mode, u32 flags, u32 mask, int nlflags, u32 filter_mask, void *vlan_fill)) { return -EOPNOTSUPP; }
LX(void *, ip_route_output_flow, (void *net, void *flp, const void *sk)) { return ERR_PTR(-ENETUNREACH); }
LX(int, __neigh_event_send, (void *neigh, void *skb, const bool immediate_ok)) { return 1; }
LX(int, __ipv6_addr_type, (const void *addr)) { return 0; }
LX(void *, nla_find, (const void *head, int len, int attrtype)) { return NULL; }
LX(int, register_netdevice, (void *dev)) { return -EOPNOTSUPP; }
LX(void, napi_disable_locked, (void *napi)) { }

// ---- page pool fragments, DIM, memory
LX(unsigned long, page_pool_alloc_frag_netmem, (void *pool, unsigned int *offset, unsigned int size, gfp_t gfp)) { return 0; }
LX(void *, page_pool_alloc_frag, (void *pool, unsigned int *offset, unsigned int size, gfp_t gfp)) { return NULL; }
LX(void *, __kmalloc_cache_node_noprof, (void *cache, gfp_t flags, int node, size_t size)) { return kzalloc(size, flags); }
LX(void, __iowrite64_copy, (void *to, const void *from, size_t count))
{
	volatile u64 *out = to;
	const u64 *in = from;

	while (count--)
		*out++ = *in++;
}

// ---- small things
LX(ssize_t, simple_read_from_buffer, (void *to, size_t count, long long *ppos, const void *from, size_t available))
{
	size_t n = *ppos >= available ? 0 : min_t(size_t, count, available - *ppos);

	memcpy(to, (const char *)from + *ppos, n);
	*ppos += n;
	return n;
}

LX(void, __trace_set_current_state, (int state)) { }
LX(void, fs_reclaim_acquire, (gfp_t gfp)) { }
LX(void, fs_reclaim_release, (gfp_t gfp)) { }
LX(int, sysfs_emit, (char *buf, const char *fmt, ...)) { return 0; }
LX(int, request_firmware_direct, (const void **fw, const char *name, void *device)) { return -ENOENT; }
LX(void, ida_destroy, (void *ida)) { }
LX(int, devm_request_threaded_irq, (void *dev, unsigned int irq, irq_handler_t handler, irq_handler_t thread_fn, unsigned long irqflags, const char *devname, void *dev_id))
{
	return request_threaded_irq(irq, handler, thread_fn, irqflags, devname, dev_id);
}
LX(int, bpf_prog_add, (void *prog, int i)) { return 0; }
LX(void *, hwmon_device_register_with_info, (void *dev, const char *name, void *drvdata, const void *chip, const void *extra_groups)) { return ERR_PTR(-ENODEV); }
LX(void, _raw_read_lock_bh, (void *lock)) { }
LX(void, _raw_read_unlock_bh, (void *lock)) { }
LX(void, _raw_read_unlock, (void *lock)) { }
