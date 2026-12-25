//! winmm wave output: buffers done by event and by callback function, positions, pause and reset. The same code runs
//! on Windows and DerpOS.

use std::sync::atomic::{AtomicU32, Ordering};

#[repr(C)]
pub struct Header {
    pub data: *const i16,
    pub length: u32,
    pub recorded: u32,
    pub user: usize,
    pub flags: u32,
    pub loops: u32,
    pub next: usize,
    pub reserved: usize,
}

#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn waveOutOpen(
        out: *mut isize,
        id: u32,
        format: *const u8,
        callback: usize,
        instance: usize,
        flags: u32,
    ) -> u32;
    pub fn waveOutClose(device: isize) -> u32;
    pub fn waveOutPrepareHeader(device: isize, header: *mut Header, size: u32) -> u32;
    pub fn waveOutUnprepareHeader(device: isize, header: *mut Header, size: u32) -> u32;
    pub fn waveOutWrite(device: isize, header: *mut Header, size: u32) -> u32;
    pub fn waveOutReset(device: isize) -> u32;
    fn waveOutPause(device: isize) -> u32;
    fn waveOutRestart(device: isize) -> u32;
    fn waveOutGetPosition(device: isize, time: *mut [u32; 3], size: u32) -> u32;
    fn waveOutGetNumDevs() -> u32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEventW(security: usize, manual: i32, set: i32, name: usize) -> usize;
    fn WaitForSingleObject(handle: usize, milliseconds: u32) -> u32;
    fn Sleep(milliseconds: u32);
}

pub const RATE: u32 = 22050;
pub const SIZE: u32 = std::mem::size_of::<Header>() as u32;
pub const DONE: u32 = 1;

static OPENED: AtomicU32 = AtomicU32::new(0);
static DONE_CALLS: AtomicU32 = AtomicU32::new(0);
static CLOSED: AtomicU32 = AtomicU32::new(0);
static BAD_CALLS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn callback(device: isize, message: u32, instance: usize, header: usize, reserved: usize) {
    // every argument is read: the fifth lies on the stack
    let reserved = std::hint::black_box(reserved);
    if device == 0 || reserved != 0 || (message == 0x3BD) != (header != 0) {
        BAD_CALLS.fetch_add(1, Ordering::SeqCst);
    }
    if instance != 77 {
        return;
    }
    match message {
        0x3BB => &OPENED,
        0x3BC => &CLOSED,
        _ => &DONE_CALLS,
    }
    .fetch_add(1, Ordering::SeqCst);
}

/// PCM, one channel, 16 bit.
pub fn format() -> [u8; 18] {
    let mut f = [0u8; 18];
    f[0] = 1;
    f[2] = 1;
    f[4..8].copy_from_slice(&RATE.to_le_bytes());
    f[8..12].copy_from_slice(&(RATE * 2).to_le_bytes());
    f[12] = 2;
    f[14] = 16;
    f
}

/// A triangle of `hz` for a fifth of a second.
pub fn tone(hz: u32) -> Vec<i16> {
    (0..RATE / 5)
        .map(|i| {
            let phase = (i as u64 * hz as u64 * 65536 / RATE as u64) as i32 & 0xFFFF;
            ((phase - 32768).abs() - 16384) as i16
        })
        .collect()
}

pub fn header(samples: &[i16]) -> Header {
    Header {
        data: samples.as_ptr(),
        length: samples.len() as u32 * 2,
        recorded: 0,
        user: 0,
        flags: 0,
        loops: 0,
        next: 0,
        reserved: 0,
    }
}

unsafe fn finished(headers: &[Header]) -> usize {
    headers.iter().filter(|h| unsafe { std::ptr::read_volatile(&h.flags) } & DONE != 0).count()
}

pub fn run() {
    let samples = tone(1000);
    unsafe {
        println!("wave: devices {}", waveOutGetNumDevs() > 0);
        let format = format();
        let event = CreateEventW(0, 0, 0, 0);
        let mut device = 0isize;
        let opened = waveOutOpen(&mut device, u32::MAX, format.as_ptr(), event, 0, 0x5_0000);
        println!("wave: open {opened}, signalled {}", WaitForSingleObject(event, 1000));
        let mut headers = [header(&samples), header(&samples)];
        println!("wave: unprepared {}", waveOutWrite(device, &mut headers[0], SIZE));
        for h in &mut headers {
            waveOutPrepareHeader(device, h, SIZE);
            waveOutWrite(device, h, SIZE);
        }
        println!("wave: busy {} {}", waveOutWrite(device, &mut headers[0], SIZE), waveOutClose(device));
        let mut waits = 0;
        while finished(&headers) < 2 && waits < 10 {
            WaitForSingleObject(event, 1000);
            waits += 1;
        }
        let mut time = [2u32, 0, 0];
        waveOutGetPosition(device, &mut time, 12);
        println!("wave: done {} position {} {}", finished(&headers), time[0], time[1]);
        for h in &mut headers {
            waveOutUnprepareHeader(device, h, SIZE);
        }
        println!("wave: close {}", waveOutClose(device));

        let opened = waveOutOpen(&mut device, 0, format.as_ptr(), callback as *const () as usize, 77, 0x3_0000);
        println!("wave: function {opened}");
        // paused: nothing is played, and reset hands the buffers back
        waveOutPause(device);
        let mut held = [header(&samples), header(&samples)];
        for h in &mut held {
            waveOutPrepareHeader(device, h, SIZE);
            waveOutWrite(device, h, SIZE);
        }
        Sleep(600);
        println!("wave: paused done {}", finished(&held));
        let reset = waveOutReset(device);
        println!("wave: reset {reset} done {} calls {}", finished(&held), DONE_CALLS.load(Ordering::SeqCst));
        waveOutRestart(device);
        let mut again = header(&samples);
        waveOutPrepareHeader(device, &mut again, SIZE);
        waveOutWrite(device, &mut again, SIZE);
        for _ in 0..200 {
            if DONE_CALLS.load(Ordering::SeqCst) == 3 {
                break;
            }
            Sleep(10);
        }
        let closed = waveOutClose(device);
        let (o, d, c) = (&OPENED, &DONE_CALLS, &CLOSED);
        println!(
            "wave: close {closed} opened {} calls {} closed {}",
            o.load(Ordering::SeqCst),
            d.load(Ordering::SeqCst),
            c.load(Ordering::SeqCst)
        );
        println!("wave: bad arguments {}", BAD_CALLS.load(Ordering::SeqCst));
    }
}
