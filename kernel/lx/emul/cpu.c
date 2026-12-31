// What Linux knows of the processor (boot_cpu_data), from CPUID: drivers size cache flushes by it and choose code by its
// feature bits. Linux is built for one processor, so there is one record.
#include <linux/kernel.h>
#include <linux/string.h>
#include <asm/cpufeature.h>
#include <asm/processor.h>
#include <asm/topology.h>
#include "derp.h"

struct cpuinfo_x86 boot_cpu_data;
struct cpuinfo_x86 cpu_info; // cpu_data(0) with one processor
unsigned int __num_cores_per_package = 1;

static void cpuid_of(u32 leaf, u32 sub, u32 *a, u32 *b, u32 *c, u32 *d)
{
	asm volatile("cpuid" : "=a"(*a), "=b"(*b), "=c"(*c), "=d"(*d) : "a"(leaf), "c"(sub));
}

void lx_cpu_init(void)
{
	struct cpuinfo_x86 *cpu = &boot_cpu_data;
	u32 a, b, c, d, most, extended, vendor[3];

	cpuid_of(0, 0, &most, &vendor[0], &vendor[2], &vendor[1]);
	memcpy(cpu->x86_vendor_id, vendor, sizeof(vendor));
	cpu->x86_vendor_id[12] = 0;
	cpu->x86_vendor = !strcmp(cpu->x86_vendor_id, "GenuineIntel") ? X86_VENDOR_INTEL
			  : !strcmp(cpu->x86_vendor_id, "AuthenticAMD") ? X86_VENDOR_AMD
									 : X86_VENDOR_UNKNOWN;
	cpu->cpuid_level = most;
	cpuid_of(1, 0, &a, &b, &c, &d);
	cpu->x86 = (a >> 8 & 0xf) + ((a >> 8 & 0xf) == 0xf ? a >> 20 & 0xff : 0);
	cpu->x86_model = (a >> 4 & 0xf) | ((a >> 16 & 0xf) << 4);
	cpu->x86_stepping = a & 0xf;
	cpu->x86_capability[CPUID_1_EDX] = d;
	cpu->x86_capability[CPUID_1_ECX] = c;
	cpu->x86_clflush_size = d & 1U << 19 ? ((b >> 8) & 0xff) * 8 : 64;
	cpu->x86_cache_alignment = cpu->x86_clflush_size;
	if (most >= 7) {
		cpuid_of(7, 0, &a, &b, &c, &d);
		cpu->x86_capability[CPUID_7_0_EBX] = b;
		cpu->x86_capability[CPUID_7_ECX] = c;
		cpu->x86_capability[CPUID_7_EDX] = d;
	}
	cpu->x86_phys_bits = 36;
	cpu->x86_virt_bits = 48;
	cpuid_of(0x80000000, 0, &extended, &b, &c, &d);
	cpu->extended_cpuid_level = extended;
	if (extended >= 0x80000001) {
		cpuid_of(0x80000001, 0, &a, &b, &c, &d);
		cpu->x86_capability[CPUID_8000_0001_EDX] = d;
		cpu->x86_capability[CPUID_8000_0001_ECX] = c;
	}
	if (extended >= 0x80000004) {
		u32 *name = (u32 *)cpu->x86_model_id;

		for (a = 0; a < 3; a++)
			cpuid_of(0x80000002 + a, 0, &name[4 * a], &name[4 * a + 1], &name[4 * a + 2], &name[4 * a + 3]);
	}
	if (extended >= 0x80000008) {
		cpuid_of(0x80000008, 0, &a, &b, &c, &d);
		cpu->x86_phys_bits = a & 0xff;
		cpu->x86_virt_bits = a >> 8 & 0xff;
	}
	__num_cores_per_package = dk_cpus();
	cpu_info = boot_cpu_data;
}
