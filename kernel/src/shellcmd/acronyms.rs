//! Three commands whose names sound like something else, as a joke about people who spread fear on the internet.
//! Each name is a real acronym that says what the command does, and none of them does what the name suggests.
//! They only read or print things; none of them changes anything.

use crate::{cpu, println, task};

/// BACKDOOR: Boot Address, Core Kernel Data: Origin, Operating-system, Release.
/// Prints what this kernel is and where it was built from. There is no way in, and none is planned.
pub fn backdoor() {
    println!("BACKDOOR (Boot Address, Core Kernel Data: Origin, Operating-system, Release)");
    println!("DerpOS {}: a normal front door only, the login screen.", env!("CARGO_PKG_VERSION"));
}

/// CCP: Core Count and Parallelism. Prints how many processor cores run tasks, nothing more.
pub fn call_ccp() {
    let cores = task::cpus().len();
    println!("CCP (Core Count and Parallelism): {cores} core(s) running tasks.");
}

/// YAHU: Yield And Halt Until. Gives the processor to other tasks, then sleeps until the next interrupt.
pub fn call_yahu() {
    let before = cpu::ticks();
    task::yield_now();
    cpu::halt();
    println!("YAHU (Yield And Halt Until): woke up after {} tick(s).", cpu::ticks().saturating_sub(before));
}
