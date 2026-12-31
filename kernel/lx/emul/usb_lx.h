// Shared by the parts of the small USB core: usb.c (devices and drivers), usb_desc.c (what a device says about itself)
// and usb_urb.c (transfers).
#include <linux/module.h>
#include <linux/usb.h>
#include <linux/slab.h>
#include <linux/list.h>
#include "derp.h"
#include "lx_sched.h"

#define DEVICES 32
#define CONFIG_MAX 2048			// the longest configuration descriptor read

struct lxurb;

// A call of DerpOS during which the others run (a control transfer, and what is made of them): `current` and the
// preempt count are the caller's again afterwards.
#define LX_WAITING(call)                                  \
	({                                                \
		struct task_struct *me = derp_current_task; \
		int count = __preempt_count;              \
		int result = (call);                      \
		derp_current_task = me;                   \
		__preempt_count = count;                  \
		result;                                   \
	})

struct endpoint {
	int index;			// device
	unsigned int address;
	unsigned int maxpacket;
	struct list_head urbs;
	bool busy;			// a transfer of DerpOS is going
	bool orphan;			// ... but its URB was cancelled
	bool zlp;			// ... it is the empty packet that ends the URB's data
	struct lxurb *active;
	struct lxurb *control;		// the control URB a thread is transferring right now
	unsigned char *bounce;
};

struct lxdev {
	struct usb_device *udev;
	unsigned char *raw;		// the configuration descriptor, CONFIG_MAX bytes or fewer
	int raw_length;
	struct endpoint endpoints[32];
	int used;
};

extern struct lxdev lx_devices[DEVICES];

struct lxdev *lx_usb_find(int index);
void lx_usb_choose_configuration(int index, struct lxdev *ld);
void lx_usb_build(struct lxdev *ld, struct usb_host_config *config);
void lx_usb_select_endpoints(struct lxdev *ld, struct usb_host_interface *alt);
void lx_usb_run(void);
void lx_usb_flush(struct lxdev *ld);
