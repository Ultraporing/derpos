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
// routes entry `entry` of the MSI-X table: the number dk_msi_count counts its messages under, or -1
int dk_pci_msix(unsigned int index, unsigned int entry);
int dk_pci_taken(unsigned int index); // does a driver of DerpOS use the device?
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

// Memory in one piece for the kernel: the `count` pages at the physical addresses one behind another in a window that
// every address space of DerpOS shows (vmap). 0: no memory for the page tables.
unsigned long dk_vmap(const unsigned long *pages, unsigned long count);
void dk_vunmap(unsigned long address, unsigned long count);
// Caching of pages and device memory: how the CPU reaches `size` bytes at the physical address `at` from now on.
// Page table bits of a mapping say the same in DerpOS's order (x86 PWT: write combining, PCD with PWT: uncached).
#define LX_WRITE_BACK 0
#define LX_WRITE_COMBINE 1
#define LX_UNCACHED 2
int dk_set_caching(unsigned long at, unsigned long size, unsigned int mode); // 0, or -1 without memory for tables
// each page of the block at `address` is freed by itself from now on; 0, or -1
int dk_pages_split(unsigned long address);
void dk_meminfo(unsigned long *total, unsigned long *free); // bytes of RAM
unsigned long dk_ram_end(void);                             // one past the highest byte of RAM
unsigned int dk_cpus(void);
int dk_boot_display(void); // the PCI index of the card the firmware drew on, or -1
void dk_power(int restart);
// The FPU and vector registers for a short piece of code that does not sleep: saved, reset, and given back
void dk_fpu_begin(void);
void dk_fpu_end(void);

// Device firmware the user installed (src/firmware): the size of the installed file `name` (0: not there), and its
// bytes into a buffer of that size (0, or -1 if it is gone or changed). Both may wait. `quiet`: say nothing.
unsigned long dk_firmware_size(const char *name, unsigned long length, unsigned int quiet);
int dk_firmware_read(const char *name, unsigned long length, void *buffer, unsigned long size, unsigned int quiet);

// Programs that use a driver (src/process/dri_calls.rs): the calling thread's program. A thread without one gets
// failures. The first five may give up the processor while they wait for the program.
// `mm`: the program whose memory it is (an `mm_struct` of gpu/mm.c), 0 the calling thread's
// bytes not copied; `fault` 0: no driver is asked for a page the program lacks (page faults disabled)
unsigned long dk_copy_in(unsigned long mm, void *to, unsigned long from, unsigned long length, unsigned int fault);
unsigned long dk_copy_out(unsigned long mm, unsigned long to, const void *from, unsigned long length,
			  unsigned int fault);
unsigned long lx_user_mm(void); // the `mm` of `current` for the two above (emul/sched.c)
// The memory of programs (src/process/mm.rs). The calling program's `mm_struct`, or 0.
unsigned long dk_mm_current(void);
int dk_mm_set(unsigned long mm); // the calling program's from now on; -1 if it has one or there is no program
void dk_mm_lock(unsigned long mm); // the program's memory stands still until dk_mm_unlock
void dk_mm_unlock(unsigned long mm);
// for the `count` (at most 512) pages from `address`: `wants` says 1 the page is needed, 2 for writing; gets the frame
// with 1 there, 2 writable, or 0. 0, -EFAULT, -EPERM or -ENOMEM.
long dk_mm_pages(unsigned long mm, unsigned long address, unsigned long count, unsigned long *wants,
		 unsigned long struct_size);
// Mappings of driver files in programs (src/process/revoke.rs): page `index` of `mapping` is now `frame` (with its
// caching in the low bits) for every program that lacks it; or the pages are taken out of every program
void dk_view_insert(unsigned long mapping, unsigned long index, unsigned long frame);
void dk_view_zap(unsigned long mapping, unsigned long first, unsigned long count);
struct file;
int dk_fd_reserve(unsigned int flags);                // a free descriptor, or -errno
// `writable`: the file may be mapped writable; `ino`: what fstat tells
int dk_fd_install(unsigned int fd, void *file, int writable, unsigned long ino);
// GPU memory of the calling program, counted against its memory limit: 0 without a program, ~0 if it is too much
unsigned long dk_charge(unsigned long bytes);
void dk_uncharge(unsigned long account, unsigned long bytes);
void dk_fd_release(unsigned int fd);                  // a reserved one that is not used
struct file *dk_fd_file(unsigned int fd);             // the driver file of a descriptor, or NULL
unsigned int dk_interrupted(void);                    // 0, 1: a signal waits, 2: the program is being ended

// What the extension for NVIDIA's modules asks (src/lx/nv.rs, src/process/dri_calls.rs; gpu/nv_*.c).
long dk_file_size(const char *path, unsigned long length); // or -errno
long dk_file_read(const char *path, unsigned long length, unsigned long at, void *to, unsigned long count);
long dk_file_write(const char *path, unsigned long length, unsigned long at, const void *from, unsigned long count);
long dk_file_truncate(const char *path, unsigned long length, unsigned long size); // makes the file if needed
// holds the frame of the calling program's page at `address` and backs its struct page; its physical address, or 0
// shows a mapping's frames (lx_file_mmap) in the program, at `address` (0: anywhere); the mapping is DerpOS's from
// then on, also if this fails. The address or a negative errno.
long dk_user_map(void *mapping, unsigned long pages, unsigned long address);
unsigned long dk_user_pin(unsigned long mm, unsigned long address, unsigned int write, unsigned long struct_size);
void dk_user_unpin(unsigned long frame);
struct dk_screen {
	unsigned long base; // physical
	unsigned int width, height, pitch;
};
int dk_screen(struct dk_screen *out); // the picture the firmware set up: 0, or -1
int dk_fd_close(unsigned int fd);     // a driver file of the calling program: 0 or -EBADF
int dk_fd_next(unsigned int from);    // the next descriptor that is a driver's file, or -1

// The other direction: what DerpOS calls.
void lx_run(void);                          // interrupts, due work and received packets
void *lx_enter(void);                       // the calling thread is inside: it gets a task of its own
void lx_leave(void *task);
int lx_net_count(void);                     // places used so far
unsigned int lx_net_serial(int place);      // which device holds the place (a new one, a new number); 0: none
int lx_net_open(int place, unsigned char *mac); // brings that network device up; 0 or an error
int lx_net_xmit(int place, const void *frame, unsigned long length); // 1 if the driver took it
int lx_net_carrier(int place);

// The display of a DRM driver (gpu/kms.c, DerpOS's in-kernel DRM client). Called like the rest of this direction.
struct lx_kms_mode {
	unsigned long pixels; // where the picture is (XRGB8888), in DerpOS's window
	unsigned int width, height, pitch;
};
int lx_kms_ready(void); // has a DRM driver registered a device?
// shows a picture of this size (0, 0: the size the display prefers) on every connected screen; 0 or an error
int lx_kms_show(unsigned int width, unsigned int height, struct lx_kms_mode *mode);
int lx_kms_flush(unsigned int x, unsigned int y, unsigned int width, unsigned int height);
// the sizes the screens offer, as pairs; how many there are
int lx_kms_modes(unsigned int *pairs, int capacity);
// the screens as triples (width, height, 1: on); how many there are
int lx_kms_screens(unsigned int *triples, int capacity);
void lx_kms_selftest(void); // fences, reservations and page flips, reported on the console
void lx_kms_restore(void);  // puts DerpOS's picture back after a program had the screen

// NVIDIA's modules (gpu/nv_selftest.c).
void lx_nv_selftest(void);  // what lxnv gives them, without a card
void lx_nv_card_test(void); // opens the card's device files

// Files of drivers for programs (gpu/chardev.c): pointers as numbers, negative: -errno.
long lx_dri_open(unsigned int minor); // a struct file of /dev/dri (0: card0, 128: renderD128)
void lx_file_put(struct file *file);
long lx_file_ioctl(struct file *file, unsigned int command, unsigned long argument);
long lx_file_read(struct file *file, unsigned long buffer, unsigned long length); // never waits
unsigned int lx_file_poll(struct file *file);                                     // EPOLL* bits
long lx_file_seek(struct file *file, long offset, int whence);
// maps `length` bytes (a multiple of the page) at page `pgoff`: a mapping, none of whose pages are there yet
long lx_file_mmap(struct file *file, unsigned long length, unsigned long pgoff, int writable);
// the driver's fault handler for a page a program lacks: 0, -EAGAIN if it was busy, else an error
int lx_map_fault(void *mapping, unsigned long index);
unsigned long lx_map_frame(void *mapping, unsigned long index); // what is at a page, 0: nothing yet
// mm.c: mmu notifiers hear that `[start, end)` of `mm` is about to change, and that it has; the program has ended
void lx_mm_invalidate_start(unsigned long mm, unsigned long start, unsigned long end);
void lx_mm_invalidate_end(unsigned long mm, unsigned long start, unsigned long end);
void lx_mm_gone(unsigned long mm);
void lx_map_close(void *mapping);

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
