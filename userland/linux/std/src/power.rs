//! `power`: what Linux programs see of processors and power under `/sys` and `/proc`, and setting the profile.

use std::fs;

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().to_string()
}

pub fn run() {
    let cpu = "/sys/devices/system/cpu";
    println!("power: cpus online {}", read(&format!("{cpu}/online")));
    println!("power: idle state {}", read(&format!("{cpu}/cpu0/cpuidle/state0/name")));
    // the other processors have nothing to do while this program sleeps
    std::thread::sleep(std::time::Duration::from_millis(100));
    let usage = |n| read(&format!("{cpu}/cpu{n}/cpuidle/state0/usage")).parse::<u64>().unwrap_or(0);
    println!("power: idled {}", usage(0) + usage(1) > 0);
    println!("power: no cpufreq {}", fs::metadata(format!("{cpu}/cpu0/cpufreq")).is_err());
    let profile = "/sys/firmware/acpi/platform_profile";
    let written = fs::write(profile, "low-power\n").is_ok() && read(profile) == "low-power";
    println!("power: profile written {written}");
    println!("power: bad value refused {}", fs::write(profile, "warp").is_err() && read(profile) == "low-power");
    println!("power: cpu MHz {}", read("/proc/cpuinfo").contains("cpu MHz"));
}
