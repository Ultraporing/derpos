// Batch 6: usbnet, the common part of the USB network drivers, compiled in from the Linux source.
#include <linux/module.h>
#include <linux/usb.h>
#include <linux/netdevice.h>
#include <linux/etherdevice.h>
#include <linux/ethtool.h>
#include <linux/mii.h>
#include <linux/usb/usbnet.h>
#include "derp.h"

#undef module_usb_driver
#define module_usb_driver(x)
#undef module_init
#undef module_exit
#define module_init(fn)
#define module_exit(fn)
#include "drivers/net/usb/usbnet.c"
