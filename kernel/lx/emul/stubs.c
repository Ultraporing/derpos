// What a driver imports but DerpOS cannot do yet: paths for jumbo frames, flash access and IPv6 offload. Reaching
// one says so and stops; nothing pretends to work.
extern int _printk(const char *format, ...);

#define MISSING(name)                                              \
	void name(void);                                           \
	void name(void)                                            \
	{                                                          \
		_printk("derp: the driver needs %s\n", #name);     \
		__builtin_trap();                                  \
	}

MISSING(csum_ipv6_magic)
MISSING(napi_get_frags)
MISSING(napi_gro_frags)
MISSING(ioread16_rep)
MISSING(iowrite16_rep)

// parameters keep their defaults
const char param_array_ops[64], param_ops_int[64], param_ops_uint[64];

MISSING(bpf_warn_invalid_xdp_action)
MISSING(xdp_convert_zc_to_xdp_frame)
MISSING(xdp_do_flush)
MISSING(xdp_do_redirect)
MISSING(xdp_master_redirect)
MISSING(xdp_return_frame)
MISSING(xdp_warn)
MISSING(flow_block_cb_setup_simple)
MISSING(flow_rule_match_basic)
MISSING(flow_rule_match_ct)
MISSING(flow_rule_match_enc_ipv6_addrs)
MISSING(flow_rule_match_enc_opts)
MISSING(flow_rule_match_icmp)
MISSING(flow_rule_match_meta)
MISSING(flow_rule_match_mpls)
MISSING(flow_rule_match_control)
MISSING(flow_rule_match_eth_addrs)
MISSING(flow_rule_match_vlan)
MISSING(ndo_dflt_fdb_add)
// frame preemption (igc): not offered
MISSING(ethtool_mmsv_get_mm)
MISSING(ethtool_mmsv_set_mm)
void ethtool_mmsv_init(void);
void ethtool_mmsv_init(void)
{
}
void ethtool_mmsv_stop(void);
void ethtool_mmsv_stop(void)
{
}
void ethtool_mmsv_event_handle(void);
void ethtool_mmsv_event_handle(void)
{
}
void ethtool_mmsv_link_state_handle(void);
void ethtool_mmsv_link_state_handle(void)
{
}
