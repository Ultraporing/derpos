//! winmm, the rest: loops of buffers, `waveOutBreakLoop`, messages to a thread, and `PlaySound` with a file, an image
//! in memory and a resource. The harness listens: every sound has its own pitch and length.

use crate::wave::*;

#[link(name = "winmm", kind = "raw-dylib")]
unsafe extern "system" {
    fn waveOutBreakLoop(device: isize) -> u32;
    fn PlaySoundW(name: *const u16, module: usize, flags: u32) -> i32;
    fn PlaySoundA(name: *const u8, module: usize, flags: u32) -> i32;
    fn sndPlaySoundA(name: *const u8, flags: u32) -> i32;
}

#[repr(C)]
#[derive(Default)]
struct Message {
    window: usize,
    message: u32,
    wparam: usize,
    lparam: usize,
    time: u32,
    point: [i32; 2],
    private: u32,
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetMessageW(message: *mut Message, window: usize, first: u32, last: u32) -> i32;
    fn PeekMessageW(message: *mut Message, window: usize, first: u32, last: u32, flags: u32) -> i32;
    fn PostQuitMessage(code: i32);
    fn PostThreadMessageW(thread: u32, message: u32, wparam: usize, lparam: usize) -> i32;
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn GetLastError() -> u32;
    fn Sleep(milliseconds: u32);
}

const SYNC: u32 = 0;
const ASYNC: u32 = 1;
const NODEFAULT: u32 = 2;
const MEMORY: u32 = 4;
const LOOP: u32 = 8;
const NOSTOP: u32 = 0x10;
const ALIAS: u32 = 0x1_0000;
const FILENAME: u32 = 0x2_0000;
const RESOURCE: u32 = 0x4_0004;

/// A WAV file of `tenths` tenths of a second of a triangle of `hz`.
fn wav(hz: u32, tenths: u32) -> Vec<u8> {
    let samples: Vec<u8> = tone(hz).iter().flat_map(|s| s.to_le_bytes()).collect();
    let data: Vec<u8> = samples.iter().copied().cycle().take((RATE * tenths / 10 * 2) as usize).collect();
    let mut file = b"RIFF".to_vec();
    file.extend((36 + data.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend(&format()[..16]);
    file.extend(b"data");
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(data);
    file
}

fn done(header: &Header) -> bool {
    unsafe { std::ptr::read_volatile(&header.flags) & DONE != 0 }
}

fn wait_done(header: &Header) -> bool {
    for _ in 0..300 {
        if done(header) {
            return true;
        }
        unsafe { Sleep(10) };
    }
    false
}

/// A loop of two buffers played four times, endless loops ended by `waveOutBreakLoop` and a loop with nothing in it.
unsafe fn loops() {
    let samples = tone(1000);
    let half = &samples[..samples.len() / 2];
    let format = format();
    let mut device = 0isize;
    unsafe {
        println!("waveplay: open {}", waveOutOpen(&mut device, u32::MAX, format.as_ptr(), 0, 0, 0));
        let mut two = [header(half), header(half)];
        for (h, flags) in two.iter_mut().zip([4, 8]) {
            waveOutPrepareHeader(device, h, SIZE);
            (h.flags, h.loops) = (h.flags | flags, 4);
        }
        for h in &mut two {
            waveOutWrite(device, h, SIZE);
        }
        Sleep(400);
        let early = done(&two[0]);
        let ended = wait_done(&two[1]);
        println!("waveplay: loop early {early} ended {} {ended}", done(&two[0]));
        for h in &mut two {
            waveOutUnprepareHeader(device, h, SIZE);
        }
        Sleep(200);
        let silence = vec![0i16; 2205];
        for data in [&silence[..], &silence[..0]] {
            let mut endless = header(data);
            waveOutPrepareHeader(device, &mut endless, SIZE);
            (endless.flags, endless.loops) = (endless.flags | 12, u32::MAX);
            waveOutWrite(device, &mut endless, SIZE);
            Sleep(300);
            let before = done(&endless);
            let broken = waveOutBreakLoop(device);
            println!("waveplay: endless {} done {before} break {broken} {}", data.len(), wait_done(&endless));
            waveOutUnprepareHeader(device, &mut endless, SIZE);
        }
        println!("waveplay: close {}", waveOutClose(device));
    }
}

/// `CALLBACK_THREAD`: the messages of a device come to this thread's `GetMessage`.
unsafe fn thread_messages() {
    let format = format();
    let samples = vec![0i16; 2205];
    let mut device = 0isize;
    unsafe {
        let nowhere = waveOutOpen(&mut device, 0, format.as_ptr(), 0x7FFF_FFF0, 0, 0x2_0000);
        let posted = PostThreadMessageW(0x7FFF_FFF0, 0x400, 0, 0);
        println!("waveplay: no thread {nowhere} {posted} {}", GetLastError());
        let me = GetCurrentThreadId() as usize;
        let opened = waveOutOpen(&mut device, 0, format.as_ptr(), me, 0, 0x2_0000);
        println!("waveplay: thread open {opened}");
        let mut h = header(&samples);
        waveOutPrepareHeader(device, &mut h, SIZE);
        waveOutWrite(device, &mut h, SIZE);
        let mut message = Message::default();
        for wanted in [0x3BB, 0x3BD, 0x3BC] {
            GetMessageW(&mut message, 0, 0, 0);
            let header_given = message.lparam == &raw const h as usize;
            let right = message.wparam == device as usize && message.window == 0;
            println!("waveplay: message {:x} {} {right} {header_given}", message.message, message.message == wanted);
            if wanted == 0x3BD {
                waveOutUnprepareHeader(device, &mut h, SIZE);
                waveOutClose(device);
            }
        }
        // looking without taking, and a range of messages
        PostThreadMessageW(me as u32, 0x402, 1, 0);
        PostThreadMessageW(me as u32, 0x403, 2, 0);
        let looked = [(0x403, 0), (0, 0), (0, 1), (0, 1), (0, 1)].map(|(only, flags)| {
            let found = PeekMessageW(&mut message, 0, only, only, flags) != 0;
            if found { message.message } else { 0 }
        });
        println!("waveplay: peek {looked:x?}");
        // another thread's quit is not this thread's
        let other = std::thread::spawn(|| {
            PostQuitMessage(5);
            let mut message = Message::default();
            (GetMessageW(&mut message, 0, 0, 0), message.wparam)
        });
        let theirs = other.join().unwrap_or_default();
        println!("waveplay: other quit {theirs:?} {}", PeekMessageW(&mut message, 0, 0, 0, 1));
        // from another thread, and WM_QUIT ends the loop
        let other = std::thread::spawn(move || {
            PostThreadMessageW(me as u32, 0x401, 7, 8);
            PostThreadMessageW(me as u32, 0x12, 0, 0);
        });
        let first = GetMessageW(&mut message, 0, 0, 0);
        println!("waveplay: posted {first} {:x} {} {}", message.message, message.wparam, message.lparam);
        println!("waveplay: quit {}", GetMessageW(&mut message, 0, 0, 0));
        let _ = other.join();
    }
}

unsafe fn play_sound() {
    let memory = wav(500, 3);
    let file = wav(1500, 3);
    std::fs::write("PLAY.WAV", &file).expect("cannot write PLAY.WAV");
    let name: Vec<u16> = "PLAY.WAV\0".encode_utf16().collect();
    let pause = || unsafe { Sleep(200) };
    unsafe {
        println!("waveplay: memory {}", PlaySoundA(memory.as_ptr(), 0, MEMORY | SYNC));
        pause();
        println!("waveplay: file {}", PlaySoundW(name.as_ptr(), 0, FILENAME | SYNC));
        pause();
        println!("waveplay: narrow file {}", sndPlaySoundA(c"PLAY.WAV".as_ptr().cast(), SYNC | NODEFAULT) != 0);
        pause();
        let resource = 9 as *const u16;
        println!("waveplay: resource {}", PlaySoundW(resource, 0, RESOURCE | ASYNC));
        println!("waveplay: busy {}", PlaySoundA(memory.as_ptr(), 0, MEMORY | ASYNC | NOSTOP));
        Sleep(600);
        let looped = wav(750, 1);
        println!("waveplay: looped {}", PlaySoundA(looped.as_ptr(), 0, MEMORY | ASYNC | LOOP));
        drop(looped);
        Sleep(500);
        println!("waveplay: stop {}", PlaySoundW(std::ptr::null(), 0, 0));
        pause();
        let missing = PlaySoundA(c"NONE.WAV".as_ptr().cast(), 0, FILENAME | NODEFAULT);
        let alias = PlaySoundA(c"SystemExit".as_ptr().cast(), 0, ALIAS | NODEFAULT);
        let garbage = [7u8; 64];
        let not_wave = PlaySoundA(garbage.as_ptr(), 0, MEMORY);
        let no_resource = PlaySoundW(10 as *const u16, 0, RESOURCE);
        println!("waveplay: refused {missing} {alias} {not_wave} {no_resource}");
        // a pointer to nothing and an image that says it is longer than the memory it is in
        let nowhere = PlaySoundA(16 as *const u8, 0, MEMORY);
        let mut long = wav(500, 1);
        long[40..44].copy_from_slice(&0x00F0_0000u32.to_le_bytes());
        long[4..8].copy_from_slice(&0x00F0_0024u32.to_le_bytes());
        let cut = PlaySoundA(long.as_ptr(), 0, MEMORY);
        println!("waveplay: bad images {nowhere} {cut} still {}", PlaySoundW(std::ptr::null(), 0, 0));
        // endless sounds started one after another leave no device behind
        for _ in 0..12 {
            PlaySoundA(memory.as_ptr(), 0, MEMORY | ASYNC | LOOP);
        }
        let mut device = 0isize;
        let opened = waveOutOpen(&mut device, 0, format().as_ptr(), 0, 0, 0);
        println!("waveplay: after many {opened}");
        waveOutClose(device);
    }
    let _ = std::fs::remove_file("PLAY.WAV");
}

pub fn run() {
    unsafe {
        loops();
        thread_messages();
        play_sound();
    }
}
