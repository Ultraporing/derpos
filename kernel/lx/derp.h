// All that the emulation layer (emul/, built against the Linux headers) asks of DerpOS (src/lx/exports.rs).
// The DerpOS side knows nothing about Linux structures. A function takes at most six arguments.
#pragma once

struct dk_pci {
	unsigned short vendor, device, sub_vendor, sub_device;
	unsigned int class_code; // class, subclass, programming interface
	unsigned char bus, devfn, revision;
};

void dk_log(const char *text, unsigned long length);
void *dk_alloc(unsigned long size); // zeroed, 16 byte aligned
void dk_free(void *memory);
int dk_pci_get(unsigned int index, struct dk_pci *out);        // 0, or -1 past the last device
unsigned long dk_pci_bar(unsigned int index, unsigned int bar, // size in bytes, 0: no such BAR
			 unsigned long *start, int *io);
