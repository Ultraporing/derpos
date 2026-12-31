// Linux's own drivers/dma-buf/dma-buf.c, unchanged.
// Its initcall is this module's init; a module that stays needs no exit.
#include <linux/init.h>
#include <linux/module.h>
#undef __exitcall
#define __exitcall(function)
#include "drivers/dma-buf/dma-buf.c"
