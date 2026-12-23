//! `hello-winstd fibers`: fibers switching between each other, their parameters, registers and stacks, and a panic
//! caught on a fiber's stack. The output is the same on Windows and on DerpOS.

use std::ffi::c_void;
use std::hint::black_box;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ConvertThreadToFiber(parameter: *mut c_void) -> *mut c_void;
    fn ConvertFiberToThread() -> i32;
    fn CreateFiber(size: usize, start: extern "system" fn(*mut c_void), parameter: *mut c_void) -> *mut c_void;
    fn SwitchToFiber(fiber: *mut c_void);
    fn DeleteFiber(fiber: *mut c_void);
    fn IsThreadAFiber() -> i32;
}

static mut MAIN: *mut c_void = std::ptr::null_mut();

extern "system" fn worker(parameter: *mut c_void) {
    let name = parameter as usize;
    let mut sum = name as f64;
    for step in 1..=3 {
        sum = black_box(sum * 2.0 + step as f64);
        println!("fiber {name} step {step} sum {sum}");
        unsafe { SwitchToFiber(MAIN) };
    }
    let caught = std::panic::catch_unwind(|| deep(black_box(20)));
    println!("fiber {name} caught a panic: {}", caught.is_err());
    unsafe { SwitchToFiber(MAIN) };
}

fn deep(n: u32) -> u32 {
    let data = black_box([n; 512]);
    if n == 0 {
        panic!("bottom");
    }
    deep(n - 1) + data[7]
}

pub fn run() {
    std::panic::set_hook(Box::new(|_| {}));
    unsafe {
        println!("fiber before: {}", IsThreadAFiber());
        MAIN = ConvertThreadToFiber(std::ptr::null_mut());
        println!("fiber after: {}", IsThreadAFiber());
        let one = CreateFiber(0, worker, 1 as *mut c_void);
        let two = CreateFiber(256 * 1024, worker, 2 as *mut c_void);
        let mut kept = black_box(10.5f64);
        for round in 0..4 {
            SwitchToFiber(one);
            SwitchToFiber(two);
            kept += round as f64;
        }
        println!("main kept {kept}");
        DeleteFiber(one);
        DeleteFiber(two);
        println!("back to a thread: {} {}", ConvertFiberToThread(), IsThreadAFiber());
    }
}
