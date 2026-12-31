// The floating point registers for the display code (DC), whose timing calculations are in C doubles: DerpOS saves what
// the thread that runs had there, with interrupts off until the end.
#include <linux/export.h>
#include <asm/fpu/api.h>
#include "derp.h"

void kernel_fpu_begin_mask(unsigned int mask)
{
	dk_fpu_begin();
}

void kernel_fpu_end(void)
{
	dk_fpu_end();
}
