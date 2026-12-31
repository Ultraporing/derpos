// All that the emulation layer (emul/, built against the Linux headers) asks of DerpOS (src/lx/exports.rs).
// The DerpOS side knows nothing about Linux structures. A function takes at most six arguments.
//
// DerpOS runs all of this code on one thread at a time (one lock, the "processor" of the modules), which the thread
// gives up only while it sleeps: nothing here needs a lock of its own against another processor.
#pragma once

struct dk_pci {
	unsigned short vendor, device, sub_vendor, sub_device;
	unsigned int class_code; // class, subclass, programming interface
	unsigned char bus, devfn, revision;
};

void dk_log(const char *text, unsigned long length);
// zeroed memory a device can reach (physical address = pointer); align is a power of two
void *dk_alloc(unsigned long size, unsigned long align);
void dk_free(void *memory);
// for a device that reaches addresses up to mask only; contiguous, as all memory of the heap
void *dk_alloc_dma(unsigned long size, unsigned long align, unsigned long long mask);
// the page allocator: struct pages lie at dk_vmemmap() + frame number; blocks are given by their physical address
unsigned long dk_vmemmap(void);
// a block below the physical address `limit`; 0: none
unsigned long dk_pages(unsigned int order, unsigned long struct_size, unsigned long limit);
unsigned long dk_pages_head(unsigned long address);                     // start of the block address is in, or 0
void dk_pages_free(unsigned long address);
unsigned long dk_time_ms(void);
void dk_delay_us(unsigned long microseconds);
int dk_pci_get(unsigned int index, struct dk_pci *out);        // 0, or -1 past the last device
unsigned long dk_pci_bar(unsigned int index, unsigned int bar, // size in bytes, 0: no such BAR
			 unsigned long *start, int *io);
unsigned int dk_pci_read(unsigned int index, unsigned int offset); // 32 bits of configuration space
void dk_pci_write(unsigned int index, unsigned int offset, unsigned int value);
int dk_pci_msi(unsigned int index);                            // 0: the device sends MSI, DerpOS wakes the poller
#define DK_NET_DEVICES 8 // network devices that can be run, each known by its place in the list
void dk_net_frame(int place, const void *frame, unsigned long length);

// Threads (src/lx/threads.rs). The caller holds the lock of the module code. A new thread takes it before `run` and
// gives it back when `run` returns; dk_sleep, dk_yield and dk_irq_wait give it up meanwhile.
void dk_thread(void (*run)(void *), void *argument);
void dk_sleep(unsigned long key, unsigned long microseconds); // until dk_wake(key), at most that long
void dk_wake(unsigned long key);
void dk_yield(void);              // lets the others that wait for the lock go first
unsigned long dk_irq_count(void); // interrupts and dk_irq_raise so far
void dk_irq_wait(unsigned long seen, unsigned long microseconds); // unless there were more than `seen` since
void dk_irq_raise(void);
unsigned long dk_msi_count(unsigned int index); // MSIs of the device so far
unsigned long dk_time_us(void);

// The other direction: what DerpOS calls.
void lx_run(void);                          // interrupts, due work and received packets
void *lx_enter(void);                       // the calling thread is inside: it gets a task of its own
void lx_leave(void *task);
int lx_net_count(void);                     // places used so far
unsigned int lx_net_serial(int place);      // which device holds the place (a new one, a new number); 0: none
int lx_net_open(int place, unsigned char *mac); // brings that network device up; 0 or an error
int lx_net_xmit(int place, const void *frame, unsigned long length); // 1 if the driver took it
int lx_net_carrier(int place);

// Between the files of the emulation layer.
void lx_netdev_poll(void);
struct sk_buff;
void lx_net_deliver(const struct sk_buff *skb); // a received frame, on its way to DerpOS
void lx_phy_run(void);
struct phylink;
struct phy_device;
void lx_phylink_change(struct phylink *link, struct phy_device *phy); // the PHY's link changed
void lx_phylink_run(void);                                            // fixed links that were just started
extern unsigned long vmemmap_base;
_Bool lx_pages_init(void);
void lx_buffer_free(void *address); // a packet's memory

// USB: devices are numbered in the order DerpOS lists them (index), the same number for the life of the device.
// Transfers: a buffer must not cross a 64 KiB boundary (the layer bounces everything through its own buffers).
int dk_usb_info(int index, unsigned char *descriptor, unsigned char *config, int capacity, int *speed);
                                                                // config length, or -1 if no such device
int dk_usb_present(int index);                                  // is it still the device dk_usb_info described?
int dk_usb_control(int index, unsigned long long setup, void *buffer);  // the 8 byte setup packet as a number; bytes moved, or -errno
int lx_usb_control(int index, unsigned char type, unsigned char request, unsigned short value, unsigned short at,
		   void *buffer, unsigned short length);
int dk_usb_set_config(int index, const unsigned char *config, int length);  // makes this configuration the active one
int dk_usb_select(int index, int interface, int alt);           // SET_INTERFACE and the endpoints of that setting
int dk_usb_submit(int index, unsigned int endpoint, void *buffer, unsigned int length); // one transfer; 0 or -errno
int dk_usb_poll(int index, unsigned int endpoint);              // -115 while going, bytes when done, or -errno
void lx_usb_run(void);
_Bool lx_usb_active(void); // is there a device whose transfers have to be looked at?
void lx_usb_scan(void);
