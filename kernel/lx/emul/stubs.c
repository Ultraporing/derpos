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

MISSING(__alloc_pages_noprof)
MISSING(__folio_put)
MISSING(csum_ipv6_magic)
MISSING(napi_get_frags)
MISSING(napi_gro_frags)
MISSING(ioread16_rep)
MISSING(iowrite16_rep)

// parameters keep their defaults
const char param_array_ops[64], param_ops_int[64], param_ops_uint[64];
