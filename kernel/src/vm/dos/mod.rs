//! DOS programs in a real mode guest (issue #31). The guest has 1 MiB (and the 64 KiB above it) of its own memory;
//! its interrupt table points into stubs at F000:0000 that leave the guest with VMMCALL, and this module serves
//! what DOS and the BIOS would: INT 10h, 16h, 1Ah, 21h and a few more (`bios.rs`, `int21.rs`). A program is loaded
//! as `.COM` or `.EXE` (`load.rs`). Ports are answered by `ports.rs`.
//!
//! The guest is hostile input. It cannot reach the host's memory; every address it hands to a service is
//! checked against the guest's own RAM, every count is bounded, and anything the module does not know ends the
//! guest instead of being guessed. What is there and what is missing: docs/dos.md.

mod audio;
mod bios;
mod cga;
mod disk;
mod dma;
mod dpmi;
mod dpmi31;
mod dpmi_exc;
mod dpmi_frames;
mod dpmi_irq;
mod dpmi_raw;
mod dpmi_rm;
mod ems;
mod exec;
pub mod fileio;
mod int21;
mod keys;
mod load;
mod midi;
mod midi_synth;
mod misc21;
mod mouse;
mod opl;
mod opl_synth;
mod packet;
mod sb;
mod sb_adpcm;
mod sb_mixer;
mod sb_record;
mod textmode;
mod timer;
mod vbe;
mod vbe_display;
mod vga;
mod video_bios;
mod xms;

pub use keys::GuestKey;

use super::{Exit, Machine, Reg};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use ems::Ems;
use mouse::Mouse;
use textmode::Text;
use timer::Timer;
use vga::Vga;
use xms::Xms;

/// Extended memory above 1 MiB for DOS extenders, in KiB.
pub const EXTENDED_KB: usize = 32 * 1024;
/// The guest's RAM: 1 MiB, the extended memory above it and what the host adds behind that.
pub const RAM: usize = VIDEO + VIDEO_BYTES;
/// Behind the extended memory: the stacks of protected mode handlers the DPMI host calls (64 KiB).
const HOST_STACKS: usize = 0x10_0000 + EXTENDED_KB * 1024;
/// Behind them: the video memory of the VESA modes.
const VIDEO: usize = HOST_STACKS + 0x1_0000;
const VIDEO_BYTES: usize = 2 << 20;
/// Segment of the interrupt stubs and the BIOS data the guest may read.
const BIOS: u16 = 0xF000;
/// First paragraph the program area starts at, and the end of conventional memory (640 KiB).
const FIRST: u16 = 0x0800;
const TOP: u16 = 0xA000;
const MAX_FILES: usize = 20;
const MAX_FILE: usize = 16 << 20;

/// What the guest's world looks like from the host.
pub trait Host {
    /// Text the program writes (bytes of the DOS character set).
    fn write(&mut self, bytes: &[u8]);
    /// The next key press or release, if there is one.
    fn poll_key(&mut self) -> Option<GuestKey>;
    /// Waits a little (until a key or the next tick).
    fn idle(&mut self);
    /// The mouse since the last look: movement (x right, y down) and the buttons held (1 left, 2 right, 4 middle).
    fn poll_mouse(&mut self) -> Option<(i32, i32, u8)> {
        None
    }
    /// The program uses the mouse driver (called at every use): from now on its pointer reports are wanted.
    fn use_mouse(&mut self) {}
    /// The whole content of a file, if it can be read.
    fn read_file(&mut self, path: &str) -> Option<Vec<u8>>;
    /// Creates or replaces a file; false if that is not possible (read only volume, no space).
    fn write_file(&mut self, _path: &str, _data: &[u8]) -> bool {
        false
    }
    fn remove_file(&mut self, _path: &str) -> bool {
        false
    }
    fn make_dir(&mut self, _path: &str) -> bool {
        false
    }
    fn rename(&mut self, _from: &str, _to: &str) -> bool {
        false
    }
    /// The entries of a directory in DOS names (8.3, upper case; names that do not fit are left out).
    fn list_dir(&mut self, _path: &str) -> Option<Vec<fileio::Found>> {
        None
    }
    /// Drive 0 (A:) for INT 13h: its size in sectors of 512 bytes (0: there is none), and reading from it.
    fn floppy_sectors(&mut self) -> u64 {
        0
    }
    fn read_floppy(&mut self, _lba: u64, _out: &mut [u8]) -> bool {
        false
    }
    /// The audio stream (48 kHz stereo 16 bit): start it, how many frames fit now, queue frames, stop it.
    fn audio_start(&mut self) -> bool {
        false
    }
    fn audio_room(&mut self) -> usize {
        0
    }
    fn audio_push(&mut self, _frames: &[i16]) {}
    fn audio_stop(&mut self) {}
    /// The microphone for the card's recording, if the user allowed it: start it, take what arrived (48 kHz, one
    /// sample per frame), stop it.
    fn record_start(&mut self) -> bool {
        false
    }
    fn record_take(&mut self, _samples: &mut VecDeque<i16>) {}
    fn record_stop(&mut self) {}
    /// Environment variables the user gave (`dos -e NAME=value`).
    fn variables(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// Is there a network for the program (`dos -n`)? Then it gets a packet driver.
    fn network(&mut self) -> bool {
        false
    }
    /// An Ethernet frame the program sends.
    fn net_send(&mut self, _frame: &[u8]) {}
    /// The next Ethernet frame for the program.
    fn net_receive(&mut self) -> Option<Vec<u8>> {
        None
    }
    /// Offer the DPMI host (INT 2Fh AX=1687h) to protected mode programs.
    fn dpmi(&mut self) -> bool {
        false
    }
    /// Is there a CD-ROM (drive D:)?
    fn has_cd(&mut self) -> bool {
        false
    }
    /// Did the user ask to stop the program (Ctrl+C)?
    fn stop(&mut self) -> bool;
    /// Switches the graphics screen (of this size) on or off; the host decides where it is shown.
    fn graphics(&mut self, _on: bool, _width: usize, _height: usize) -> Result<(), &'static str> {
        Err("this host has no graphics screen")
    }
    /// The largest graphics screen (width, height) there is room for.
    fn graphics_limit(&mut self) -> (usize, usize) {
        (0, 0)
    }
    /// A finished picture of the size asked for, as 0xRRGGBB.
    fn show(&mut self, _width: usize, _height: usize, _rgb: &[u32]) {}
    /// Text for the console of the host (Unicode), as the program ends.
    fn print(&mut self, text: &str) {
        self.write(text.as_bytes());
    }
}

struct File {
    data: Vec<u8>,
    position: usize,
    path: String,
    writable: bool,
    dirty: bool,
}

pub struct Dos<H: Host> {
    machine: Machine,
    host: H,
    /// Segment of the running program's PSP, and its disk transfer area.
    psp: u16,
    dta: (u16, u16),
    files: Vec<Option<File>>,
    /// (segment, paragraphs) of the memory blocks given out.
    blocks: Vec<(u16, u16)>,
    exit: Option<u8>,
    /// The programs that started the running one (EXEC), and the exit code of the last child.
    parents: Vec<exec::Parent>,
    child_code: u16,
    last_disk: u8,
    audio: audio::Audio,
    opl: opl::Opl,
    sb: sb::Sb,
    midi: midi::Midi,
    dma: dma::Dma,
    /// The current directory below the root of the program's volume, with '/' and without a leading one.
    cwd: String,
    cursor: (u8, u8),
    /// The scan code of a key without a character that INT 21h console input still owes (the BIOS keyboard buffer
    /// itself is in guest memory, keys.rs), and the scan codes the keyboard controller still holds.
    pending_scan: Option<u8>,
    /// When INT 15h 86h last looked after keys, screen and sound (time stamp counter).
    serviced: u64,
    scans: VecDeque<u8>,
    keyboard_busy: bool,
    timer: Timer,
    vga: Vga,
    mouse: Mouse,
    /// What a directory search (4Eh) has left to give to 4Fh.
    search: Vec<fileio::Found>,
    xms: Xms,
    text: Text,
    ems: Ems,
    dpmi: dpmi::Dpmi,
    packet: packet::Packet,
    /// A DPMI real mode call is being served: segments are real mode ones, the flags are in `rm_flags`.
    rm_call: bool,
    rm_flags: Option<u16>,
}

/// Runs a DOS program (`.COM` or `.EXE`) until it ends; returns its exit code.
pub fn run<H: Host>(host: H, program: &[u8], name: &str, args: &str) -> Result<u8, String> {
    let machine = Machine::new(RAM).map_err(String::from)?;
    let mut dos = Dos {
        machine,
        host,
        psp: FIRST,
        dta: (FIRST, 0x80),
        files: Vec::new(),
        blocks: Vec::new(),
        exit: None,
        parents: Vec::new(),
        child_code: 0,
        last_disk: 0,
        audio: audio::Audio::default(),
        opl: opl::Opl::new(),
        sb: sb::Sb::default(),
        midi: midi::Midi::default(),
        dma: dma::Dma::default(),
        cwd: String::new(),
        cursor: (0, 0),
        pending_scan: None,
        serviced: 0,
        scans: VecDeque::new(),
        keyboard_busy: false,
        timer: Timer::new(),
        vga: Vga::new(),
        mouse: Mouse::new(),
        search: Vec::new(),
        xms: Xms::default(),
        text: Text::default(),
        ems: Ems::default(),
        dpmi: dpmi::Dpmi::default(),
        packet: packet::Packet::default(),
        rm_call: false,
        rm_flags: None,
    };
    dos.files.resize_with(MAX_FILES, || None);
    dos.install_bios();
    dos.init_keyboard();
    dos.init_text();
    dos.install_ems();
    dos.install_packet();
    if dos.host.dpmi() {
        dos.dpmi_install();
    }
    dos.load(program, name, args)?;
    let result = dos.execute();
    dos.flush_all();
    dos.leave_graphics();
    dos.text_end();
    dos.audio_end();
    result
}

impl<H: Host> Dos<H> {
    fn execute(&mut self) -> Result<u8, String> {
        loop {
            self.update_ticks();
            self.deliver_interrupts();
            self.window_return();
            match self.machine.run() {
                Exit::Call { cs: BIOS, ip } if ip < 0x400 && ip % 4 == 0 => self.service((ip / 4) as u8),
                Exit::Call { cs: BIOS, ip } if ip == xms::ENTRY + 5 => self.xms_call(),
                Exit::Call { cs: BIOS, ip } if !self.machine.protected() && self.packet_call(ip) => {}
                Exit::Call { cs: BIOS, ip } if ip == dpmi::SWITCH => self.dpmi_switch(),
                Exit::Call { cs: BIOS, ip } if self.dpmi.active && ip == dpmi::REAL_RET => self.real_return(),
                Exit::Call { cs: BIOS, ip }
                    if self.dpmi.active && (dpmi::CALLBACKS..dpmi::CALLBACKS + 64).contains(&ip) =>
                {
                    self.callback_enter((ip - dpmi::CALLBACKS) as usize / 4)
                }
                Exit::Call { cs: BIOS, ip }
                    if self.dpmi.active && ip == dpmi_raw::RAW_REAL && !self.machine.protected() =>
                {
                    self.raw_to_protected()
                }
                Exit::Call { ip, .. } if self.dpmi.active && self.machine.protected() => self.pm_call(ip),
                Exit::Call { cs: ems::SEGMENT, ip: 0 } => self.ems_service(),
                Exit::Interrupted => {
                    if self.host.stop() {
                        return Err(String::from("stopped"));
                    }
                    self.pump_keys();
                    self.present();
                    self.audio_pump();
                }
                Exit::In { port, bytes } => {
                    let value = self.port_in(port);
                    self.machine.answer(value, bytes);
                }
                Exit::Out { port, value, bytes } => self.port_out(port, value, bytes),
                // before an IRET while ticks wait: the next one goes in now, it runs before the IRET
                Exit::Iret => self.next_tick(),
                Exit::Halt => {
                    if !self.waiting_for_interrupt() {
                        return Err(String::from("the program halted and nothing will wake it"));
                    }
                    // wait for the next interrupt the program has asked for
                    self.pump_keys();
                    let since = crate::cpu::ticks();
                    // with a network a halt also ends after a BIOS tick, as on a PC: a program that waits for a
                    // frame with a time limit goes on when none comes
                    while !self.interrupt_due() && !(self.packet_listening() && crate::cpu::ticks() > since + 5) {
                        if self.host.stop() {
                            return Err(String::from("stopped"));
                        }
                        self.present();
                        self.host.idle();
                        self.pump_keys();
                        self.audio_pump();
                    }
                    self.machine.wake();
                    // the exit leaves the instruction pointer at the HLT: go on behind it once the interrupt came
                    let eip = self.machine.eip();
                    let at = (self.machine.descriptor(1).3 as usize).wrapping_add(eip as usize);
                    if self.linear(at, 1).is_some_and(|b| b[0] == 0xF4) {
                        self.machine.set_eip(eip.wrapping_add(1));
                    }
                }
                Exit::Call { cs, ip } => return Err(alloc::format!("VMMCALL at {cs:04x}:{ip:04x}")),
                Exit::Other(code) => return Err(alloc::format!("the guest stopped (exit code {code:#x})")),
                Exit::TaskSwitch => {
                    return Err("the program switched tasks in hardware, not carried out on VT-x".into());
                }
            }
            if let Some(code) = self.exit {
                return Ok(code);
            }
        }
    }

    fn reg(&self, r: Reg) -> u16 {
        self.machine.get(r)
    }

    fn put(&mut self, r: Reg, value: u16) {
        self.machine.set(r, value);
    }

    fn al(&self) -> u8 {
        self.reg(Reg::Ax) as u8
    }

    fn ah(&self) -> u8 {
        (self.reg(Reg::Ax) >> 8) as u8
    }

    fn set_al(&mut self, value: u8) {
        let ax = self.reg(Reg::Ax);
        self.put(Reg::Ax, ax & 0xFF00 | value as u16);
    }

    fn set_ah(&mut self, value: u8) {
        let ax = self.reg(Reg::Ax);
        self.put(Reg::Ax, ax & 0x00FF | (value as u16) << 8);
    }

    /// The guest's memory at `segment:offset`, if all `length` bytes are inside its RAM.
    fn guest(&mut self, segment: u16, offset: u16, length: usize) -> Option<&mut [u8]> {
        let start = ((segment as usize) << 4) + offset as usize;
        self.linear(start, length)
    }

    /// A flag of the interrupt's caller: the `iret` of the stub restores it from the stack.
    fn flag(&mut self, mask: u16, on: bool) {
        if let Some(flags) = self.rm_flags {
            self.rm_flags = Some(if on { flags | mask } else { flags & !mask });
            return;
        }
        if self.dpmi.active && self.machine.protected() {
            // protected mode: the stub's gate pushed EIP, CS and EFLAGS
            let at = self.pushed_at(2);
            if let Some(word) = self.linear(at, 2) {
                let flags = u16::from_le_bytes([word[0], word[1]]);
                let flags = if on { flags | mask } else { flags & !mask };
                word.copy_from_slice(&flags.to_le_bytes());
            }
            return;
        }
        let (ss, sp) = (self.reg(Reg::Ss), self.reg(Reg::Sp));
        if let Some(word) = self.guest(ss, sp.wrapping_add(4), 2) {
            let flags = u16::from_le_bytes([word[0], word[1]]);
            let flags = if on { flags | mask } else { flags & !mask };
            word.copy_from_slice(&flags.to_le_bytes());
        }
    }

    fn carry(&mut self, on: bool) {
        self.flag(1, on);
    }

    fn zero(&mut self, on: bool) {
        self.flag(0x40, on);
    }
}
