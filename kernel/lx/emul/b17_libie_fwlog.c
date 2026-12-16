// Batch 17: Intel common library (libie/fwlog), compiled in because iavf, i40e, ixgbe and idpf call it.
#define CONFIG_LIBIE_FWLOG 1   // ixgbe is built with it, so the header must declare, not stub
#include "drivers/net/ethernet/intel/libie/fwlog.c"
