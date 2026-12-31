// What amdgpu asks of the rest of the system: power and reset, counters, the clock, and the parts DerpOS does not have,
// which say so.
#include <linux/dma-mapping.h>
#include <linux/i2c.h>
#include <linux/irq.h>
#include <linux/kernel.h>
#include <linux/panic.h>
#include <linux/perf_event.h>
#include <linux/power_supply.h>
#include <linux/reboot.h>
#include <linux/rwsem.h>
#include <linux/timekeeping.h>
#include <linux/fs.h>
#include <linux/backlight.h>
#include "derp.h"

// ---- power: the GPU may ask for these when it gets too hot
void orderly_poweroff(bool force)
{
	pr_emerg("derp: a driver asks to power the machine off\n");
	dk_power(0);
}

void emergency_restart(void)
{
	pr_emerg("derp: a driver asks to restart the machine\n");
	dk_power(1);
}

void add_taint(unsigned int flag, enum lockdep_ok lockdep)
{
	pr_info("derp: a driver marks the kernel as tainted (%u)\n", flag);
}

// no power supply is known, which Linux counts as mains power
int power_supply_is_system_supplied(void)
{
	return 1;
}

// ---- performance counters: there is no perf for drivers
int perf_pmu_register(struct pmu *pmu, const char *name, int type)
{
	return -EOPNOTSUPP;
}

int perf_pmu_unregister(struct pmu *pmu)
{
	return -EINVAL;
}

void perf_event_update_userpage(struct perf_event *event)
{
}

void ktime_get_ts64(struct timespec64 *ts)
{
	*ts = ns_to_timespec64(dk_time_us() * NSEC_PER_USEC);
}

// without a clock correction the raw time is the time
ktime_t ktime_get_raw(void)
{
	return ktime_get();
}

bool dma_addressing_limited(struct device *dev)
{
	return dma_get_mask(dev) < dk_ram_end() - 1;
}

loff_t default_llseek(struct file *file, loff_t offset, int whence)
{
	if (whence == SEEK_CUR)
		offset += file->f_pos;
	else if (whence != SEEK_SET)
		return -EINVAL;
	if (offset < 0)
		return -EINVAL;
	file->f_pos = offset;
	return offset;
}

// the I2C buses and devices boards would announce: none (i2c-boardinfo.c)
LIST_HEAD(__i2c_board_list);
DECLARE_RWSEM(__i2c_board_lock);
int __i2c_first_dynamic_bus_num;

// no interrupt has chip data, so an I2C client's trigger type stays as it says
struct irq_data *irq_get_irq_data(unsigned int irq)
{
	return NULL;
}

// no device tree: no backlight is named by one
struct backlight_device *devm_of_find_backlight(struct device *dev)
{
	return NULL;
}
