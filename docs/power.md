# Power: idle states, frequency, temperature

DerpOS looks after the processors' power as Linux does. `power` shows what the machine has; `power performance`,
`power balanced`, `power powersave` and `power boost on|off` change it (`settings save` keeps it: `Power.Profile`,
`Power.Boost`). Changing needs the right to configure.

Under a hypervisor (QEMU, KVM, Hyper-V, WHPX) and on processors other than Intel's and AMD's (and Hygon's) no model
specific register is touched: the hypervisor decides, idle processors use HLT, and `power` says so. Everywhere else
each register is used only where CPUID offers it, and every access survives a refusal (`cpu/msr.rs`).

## Idle

- Intel models DerpOS knows (Sandy Bridge to Meteor and Raptor Lake) have a table of MWAIT states, as `intel_idle`;
  CPUID leaf 5 filters it.
- Otherwise the `_CST` packages of the firmware's DSDT/SSDTs are used (MWAIT, I/O port C2, HLT). Only packages written
  out in the AML are read; DerpOS has no AML interpreter, so `_CST` methods that compute their answer are not.
- Otherwise C1: MWAIT on Intel, HLT elsewhere.
- Deeper states than C1 need an APIC timer and a time stamp counter that run on in them (ARAT, invariant TSC).
- How deep an idle processor goes follows how long it slept lately; the performance profile allows only states that
  wake within 10 µs.

## Frequency

| Processor | Driver | performance | balanced | powersave |
| --- | --- | --- | --- | --- |
| Intel with HWP | `intel_pstate` | min = max, preference 0 | full range, 0x80 | full range, 0xFF |
| Intel with SpeedStep | `intel_cpufreq` | top ratio | by load (ondemand) | lowest ratio |
| AMD with CPPC | `amd-pstate-epp` | min = nominal, 0 | lowest nonlinear up, 0x80 | full range, 0xFF |
| AMD with P-states | `acpi-cpufreq` | P0 | by load (ondemand) | slowest P-state |

Without HWP's preference field the energy/performance bias is set (0, 6, 15). Boost off limits Intel to the non-turbo
ratio and switches AMD's core performance boost off. Turbo/boost that the firmware disabled stays disabled. AMD
P-state frequencies are decoded for families 10h, 11h and 15h on; 12h and 14h are controlled without them.

## Sensors

- Intel: core and package temperature from the digital thermal sensors, throttling and power limit logs (sampled once
  a second; an episode between two samples is counted once), RAPL package, core, uncore and DRAM energy.
- AMD: Tctl, Tdie and the dies' temperatures over SMN (families 17h to 1Ah, as `k10temp`; 10h to 16h from the
  northbridge), RAPL package and core energy. AMD processors report no throttling (Linux shows none either).
- Energy and package values are those of the first processor package.

## For Linux programs

`/proc/cpuinfo` has `cpu MHz`, and `/sys` has, where the machine offers them:

- `devices/system/cpu/cpuN/{cpufreq,cpuidle,thermal_throttle}`, `intel_pstate/no_turbo`, `cpufreq/boost`
- `firmware/acpi/platform_profile` (`performance`, `balanced`, `low-power`)
- `class/thermal/thermal_zone0` (Intel package), `class/hwmon/hwmon0` (`coretemp` or `k10temp`)
- `class/powercap/intel-rapl:*` (refreshed once a second, which is all a program can learn from it)

`scaling_governor`, `energy_performance_preference`, `no_turbo`, `boost` and `platform_profile` can be written by
programs that may configure the system. The settings hold for all processors at once. CPUID is the processor's own.

## Tested

The registers are exercised by the self tests on made up processors (`kernel/src/power/selftest.rs`), the virtual
machine case in QEMU and the real probing in Bochs. Real Intel and AMD machines are untried (#333).
