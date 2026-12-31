// A small USB core for Linux drivers: the devices DerpOS leaves to them become struct usb_device with their interfaces
// and endpoints (usb_desc.c), drivers registered with usb_register_driver are probed for the interfaces they match,
// and URBs go to the endpoints one at a time through DerpOS's transfers (usb_urb.c).
#include <linux/usb/cdc.h>
#include "usb_lx.h"

#define DRIVERS 32
#define INDEXES (64 * 8)		// 64 device numbers for each of DerpOS's controllers (usb/lx.rs)

struct lxdev lx_devices[DEVICES];
static struct usb_driver *drivers[DRIVERS];
static struct usb_bus bus = { .bus_name = "derpos-xhci" };

struct lxdev *lx_usb_find(int index)
{
	for (int i = 0; i < DEVICES; i++)
		if (lx_devices[i].used && lx_devices[i].udev->devnum == index + 1)
			return &lx_devices[i];
	return NULL;
}

// the endpoints of an interface are set up when a driver takes it, not before
static void ready(struct usb_interface *intf)
{
	struct usb_interface_descriptor *d = &intf->cur_altsetting->desc;

	if (interface_to_usbdev(intf)->state != USB_STATE_NOTATTACHED)
		LX_WAITING(dk_usb_select(interface_to_usbdev(intf)->devnum - 1, d->bInterfaceNumber,
					 d->bAlternateSetting));
}

// ---- matching and probing
const struct usb_device_id *lx_usb_match(struct usb_interface *intf, const struct usb_device_id *id)
{
	struct usb_device *udev = interface_to_usbdev(intf);
	struct usb_interface_descriptor *d = &intf->cur_altsetting->desc;

	for (; id->match_flags; id++) {
		u16 flags = id->match_flags;

		if ((flags & USB_DEVICE_ID_MATCH_VENDOR) && id->idVendor != le16_to_cpu(udev->descriptor.idVendor))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_PRODUCT) && id->idProduct != le16_to_cpu(udev->descriptor.idProduct))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_LO) && id->bcdDevice_lo > le16_to_cpu(udev->descriptor.bcdDevice))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_HI) && id->bcdDevice_hi < le16_to_cpu(udev->descriptor.bcdDevice))
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_CLASS) && id->bDeviceClass != udev->descriptor.bDeviceClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_SUBCLASS) && id->bDeviceSubClass != udev->descriptor.bDeviceSubClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_DEV_PROTOCOL) && id->bDeviceProtocol != udev->descriptor.bDeviceProtocol)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_CLASS) && id->bInterfaceClass != d->bInterfaceClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_SUBCLASS) && id->bInterfaceSubClass != d->bInterfaceSubClass)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_PROTOCOL) && id->bInterfaceProtocol != d->bInterfaceProtocol)
			continue;
		if ((flags & USB_DEVICE_ID_MATCH_INT_NUMBER) && id->bInterfaceNumber != d->bInterfaceNumber)
			continue;
		return id;
	}
	return NULL;
}

static void probe_interface(struct usb_interface *intf)
{
	if (intf->dev.driver)
		return;
	for (int i = 0; i < DRIVERS; i++) {
		const struct usb_device_id *id;

		if (!drivers[i] || !drivers[i]->probe || !drivers[i]->id_table)
			continue;
		id = lx_usb_match(intf, drivers[i]->id_table);
		if (!id)
			continue;
		ready(intf);
		intf->dev.driver = &drivers[i]->driver;
		if (drivers[i]->probe(intf, id) == 0)
			return;
		intf->dev.driver = NULL;
	}
}

// The device is unplugged, as Linux does it: from here on everything about it fails, its URBs end with -ESHUTDOWN,
// then each driver lets go. The structures stay: a driver may still hold a pointer to them.
static void remove_device(struct lxdev *ld)
{
	struct usb_host_config *config = ld->udev->actconfig;

	ld->udev->state = USB_STATE_NOTATTACHED;
	pr_info("usb: device %d removed\n", ld->udev->devnum);
	lx_usb_flush(ld);
	for (int n = 0; n < USB_MAXINTERFACES; n++) {
		struct usb_interface *intf = config->interface[n];
		struct usb_driver *driver;

		// looked at again for each: one driver's disconnect releases the interfaces it claimed
		if (!intf || !intf->dev.driver)
			continue;
		driver = to_usb_driver(intf->dev.driver);
		if (driver->disconnect)
			driver->disconnect(intf);
		intf->dev.driver = NULL;
		dev_set_drvdata(&intf->dev, NULL);
	}
	ld->used = 0;
}

static void add_device(int index)
{
	struct lxdev *ld = NULL;
	struct usb_device *udev;
	struct usb_host_config *config;
	unsigned char descriptor[18], *config_copy;
	unsigned char *bounce[ARRAY_SIZE(ld->endpoints)];
	int speed, length;

	for (int i = 0; i < DEVICES && !ld; i++)
		if (!lx_devices[i].used)
			ld = &lx_devices[i];
	if (!ld)
		return;
	config_copy = kzalloc(CONFIG_MAX, GFP_KERNEL);
	udev = kzalloc(sizeof(*udev), GFP_KERNEL);
	config = kzalloc(sizeof(*config), GFP_KERNEL);
	length = config_copy && udev && config ?
		 dk_usb_info(index, descriptor, config_copy, CONFIG_MAX, &speed) : -1;
	if (length < 9) {
		kfree(config_copy);
		kfree(udev);
		kfree(config);
		return;
	}
	// the transfer buffers of the entry's last device serve the next one
	for (int i = 0; i < ARRAY_SIZE(ld->endpoints); i++)
		bounce[i] = ld->endpoints[i].bounce;
	memset(ld, 0, sizeof(*ld));
	ld->udev = udev;
	ld->raw = config_copy;
	ld->raw_length = length;
	memcpy(&udev->descriptor, descriptor, sizeof(descriptor));
	udev->devnum = index + 1;
	udev->bus = &bus;
	udev->speed = speed == 1 ? USB_SPEED_FULL : speed == 2 ? USB_SPEED_LOW : speed == 3 ? USB_SPEED_HIGH :
		      speed >= 5 ? USB_SPEED_SUPER_PLUS : USB_SPEED_SUPER;
	udev->state = USB_STATE_CONFIGURED;
	snprintf(udev->devpath, sizeof(udev->devpath), "%d", index + 1);
	udev->dev.init_name = "usb";
	mutex_init(&udev->dev.mutex);
	lx_usb_choose_configuration(index, ld);
	memcpy(&config->desc, ld->raw, USB_DT_CONFIG_SIZE);
	udev->config = udev->actconfig = config;
	lx_usb_build(ld, config);
	ld->used = 1;
	for (int i = 0; i < ARRAY_SIZE(ld->endpoints); i++) {
		INIT_LIST_HEAD(&ld->endpoints[i].urbs);
		ld->endpoints[i].index = index;
		ld->endpoints[i].bounce = bounce[i];
	}
	for (int n = 0; n < USB_MAXINTERFACES; n++)
		if (config->interface[n])
			lx_usb_select_endpoints(ld, config->interface[n]->cur_altsetting);
	for (int n = 0; n < USB_MAXINTERFACES; n++)
		if (config->interface[n])
			probe_interface(config->interface[n]);
}

void lx_usb_builtin(void);

// one at a time: a probe or disconnect that sleeps lets other callers in
static DEFINE_MUTEX(scanning);

void lx_usb_scan(void)
{
	lx_usb_builtin();
	mutex_lock(&scanning);
	// first those that are gone: their numbers may belong to new devices already
	for (int i = 0; i < DEVICES; i++)
		if (lx_devices[i].used && !dk_usb_present(lx_devices[i].udev->devnum - 1))
			remove_device(&lx_devices[i]);
	for (int i = 0; i < DEVICES; i++) {
		struct usb_device *udev = lx_devices[i].used ? lx_devices[i].udev : NULL;

		for (int n = 0; udev && n < USB_MAXINTERFACES; n++)
			if (udev->actconfig->interface[n])
				probe_interface(udev->actconfig->interface[n]);
	}
	for (int index = 0; index < INDEXES; index++)
		if (!lx_usb_find(index))
			add_device(index);
	mutex_unlock(&scanning);
}

int usb_register_driver(struct usb_driver *driver, struct module *owner, const char *mod_name)
{
	for (int i = 0; i < DRIVERS; i++)
		if (!drivers[i]) {
			drivers[i] = driver;
			driver->driver.name = driver->name;
			lx_usb_scan();
			return 0;
		}
	return -ENOMEM;
}

void usb_deregister(struct usb_driver *driver)
{
	for (int i = 0; i < DRIVERS; i++)
		if (drivers[i] == driver)
			drivers[i] = NULL;
}

int usb_driver_claim_interface(struct usb_driver *driver, struct usb_interface *iface, void *data)
{
	if (iface->dev.driver)
		return -EBUSY;
	ready(iface);
	iface->dev.driver = &driver->driver;
	dev_set_drvdata(&iface->dev, data);
	return 0;
}

void usb_driver_release_interface(struct usb_driver *driver, struct usb_interface *iface)
{
	iface->dev.driver = NULL;
	dev_set_drvdata(&iface->dev, NULL);
}

struct usb_interface *usb_ifnum_to_if(const struct usb_device *dev, unsigned int ifnum)
{
	return ifnum < USB_MAXINTERFACES ? dev->actconfig->interface[ifnum] : NULL;
}

int usb_set_interface(struct usb_device *dev, int interface, int alternate)
{
	struct usb_interface *intf = usb_ifnum_to_if(dev, interface);
	int error;

	if (dev->state == USB_STATE_NOTATTACHED)
		return -ENODEV;
	if (!intf)
		return -EINVAL;
	for (int i = 0; i < intf->num_altsetting; i++)
		if (intf->altsetting[i].desc.bAlternateSetting == alternate) {
			error = LX_WAITING(dk_usb_select(dev->devnum - 1, interface, alternate));
			if (error)
				return error;
			if (dev->state == USB_STATE_NOTATTACHED) // gone while this waited
				return -ENODEV;
			intf->cur_altsetting = &intf->altsetting[i];
			lx_usb_select_endpoints(lx_usb_find(dev->devnum - 1), &intf->altsetting[i]);
			return 0;
		}
	return -EINVAL;
}

// ---- the rest: power management and locking have nothing to do here
int usb_lock_device_for_reset(struct usb_device *udev, const struct usb_interface *iface) { return 0; }
int usb_reset_device(struct usb_device *udev) { return -ENOSYS; }
void usb_queue_reset_device(struct usb_interface *dev) { }

int usb_driver_set_configuration(struct usb_device *udev, int config) { return -ENOSYS; }

// the two calls of the Linux USB core that other drivers use to test their own id tables
int usb_match_one_id(struct usb_interface *intf, const struct usb_device_id *id)
{
	struct usb_device_id table[2] = { *id };

	return lx_usb_match(intf, table) != NULL;
}
