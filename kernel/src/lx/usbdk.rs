//! The `dk_usb_*` functions of lx/derp.h: the calling convention of Linux, the work in `usb/lx.rs`.

use super::threads::released;
use crate::usb::lx;

extern "sysv64" fn dk_usb_info(
    index: i32,
    descriptor: *mut u8,
    config: *mut u8,
    capacity: i32,
    speed: *mut i32,
) -> i32 {
    // SAFETY: the layer passes an 18 byte descriptor buffer and a configuration buffer of `capacity` bytes
    let (descriptor, config) = unsafe {
        (
            core::slice::from_raw_parts_mut(descriptor, 18),
            core::slice::from_raw_parts_mut(config, capacity.max(0) as usize),
        )
    };
    match lx::info(index.max(0) as usize, descriptor, config) {
        Some((length, s)) => {
            // SAFETY: `speed` is the layer's variable
            unsafe { speed.write(s as i32) };
            length as i32
        }
        None => -1,
    }
}

extern "sysv64" fn dk_usb_present(index: i32) -> i32 {
    lx::present(index.max(0) as usize) as i32
}

extern "sysv64" fn dk_usb_control(index: i32, setup: u64, buffer: *mut u8) -> i32 {
    let length = (setup >> 48) as usize;
    // SAFETY: the layer's bounce buffer of at least `length` bytes (an empty request may pass null)
    let data = if length == 0 { &mut [][..] } else { unsafe { core::slice::from_raw_parts_mut(buffer, length) } };
    released(|| {
        lx::control(
            index.max(0) as usize,
            setup as u8,
            (setup >> 8) as u8,
            (setup >> 16) as u16,
            (setup >> 32) as u16,
            data,
        )
    })
}

extern "sysv64" fn dk_usb_set_config(index: i32, config: *const u8, length: i32) -> i32 {
    // SAFETY: the layer's copy of the configuration descriptor
    let config = unsafe { core::slice::from_raw_parts(config, length.max(0) as usize) };
    released(|| lx::set_config(index.max(0) as usize, config))
}

extern "sysv64" fn dk_usb_select(index: i32, interface: i32, alt: i32) -> i32 {
    released(|| lx::select(index.max(0) as usize, interface as u8, alt as u8))
}

extern "sysv64" fn dk_usb_submit(index: i32, endpoint: u32, buffer: *mut u8, length: u32) -> i32 {
    lx::submit(index.max(0) as usize, endpoint as u8, buffer as u64, length)
}

extern "sysv64" fn dk_usb_poll(index: i32, endpoint: u32) -> i32 {
    lx::poll(index.max(0) as usize, endpoint as u8)
}

pub fn address(name: &str) -> Option<u64> {
    Some(match name {
        "dk_usb_info" => dk_usb_info as *const () as u64,
        "dk_usb_present" => dk_usb_present as *const () as u64,
        "dk_usb_control" => dk_usb_control as *const () as u64,
        "dk_usb_set_config" => dk_usb_set_config as *const () as u64,
        "dk_usb_select" => dk_usb_select as *const () as u64,
        "dk_usb_submit" => dk_usb_submit as *const () as u64,
        "dk_usb_poll" => dk_usb_poll as *const () as u64,
        _ => return None,
    })
}
