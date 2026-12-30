//! The imports and the two COM interfaces, called through their tables.

use core::ffi::c_void;

macro_rules! imports {
    ($library:literal; $($item:item)*) => {
        #[cfg_attr(target_arch = "x86", link(name = $library, kind = "raw-dylib", import_name_type = "undecorated"))]
        #[cfg_attr(not(target_arch = "x86"), link(name = $library, kind = "raw-dylib"))]
        unsafe extern "system" {
            $($item)*
        }
    };
}

type Found = unsafe extern "system" fn(*const u8, *const u8, *const u8, usize) -> i32;

imports! { "kernel32";
    pub fn ExitProcess(code: u32) -> !;
    pub fn Sleep(milliseconds: u32);
    pub fn GetStdHandle(which: u32) -> usize;
    pub fn WriteFile(file: usize, data: *const u8, length: u32, written: *mut u32, overlapped: usize) -> i32;
    pub fn GetModuleHandleA(name: *const u8) -> usize;
    pub fn LoadLibraryA(name: *const u8) -> usize;
    pub fn GetProcAddress(module: usize, name: *const u8) -> *const c_void;
}

// the first by number, as games' import libraries do
imports! { "dsound";
    #[link_ordinal(11)]
    pub fn DirectSoundCreate8(guid: *const u8, out: *mut Device, outer: usize) -> u32;
    pub fn DirectSoundEnumerateA(found: Found, context: usize) -> u32;
}

imports! { "winmm";
    pub fn joyGetNumDevs() -> u32;
    pub fn timeGetDevCaps(caps: *mut [u32; 2], size: u32) -> u32;
    pub fn timeGetSystemTime(time: *mut [u32; 3], size: u32) -> u32;
    pub fn joyGetPos(number: u32, info: *mut u32) -> u32;
}

/// An interface: the address of the address of its methods.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq)]
pub struct Object(pub *mut *const usize);

pub type Device = Object;
pub type Buffer = Object;

pub fn null_mut() -> Object {
    Object(core::ptr::null_mut())
}

macro_rules! methods {
    ($($name:ident = $slot:literal ($($arg:ident: $type:ty),*);)*) => {
        impl Object {
            $(
                /// # Safety
                /// The object is of the interface that has this method, and the pointers suit it.
                pub unsafe fn $name(self $(, $arg: $type)*) -> u32 {
                    type Method = unsafe extern "system" fn(Object $(, $type)*) -> u32;
                    // SAFETY: the method of that number in the object's table
                    unsafe {
                        let method = (*self.0).wrapping_add($slot).read();
                        core::mem::transmute::<usize, Method>(method)(self $(, $arg)*)
                    }
                }
            )*
        }
    };
}

methods! {
    query_interface = 0(iid: *const [u32; 4], out: *mut Object);
    release = 2();
    // IDirectSound8
    create_sound_buffer = 3(description: *const Description, out: *mut Buffer, outer: usize);
    duplicate = 5(original: Buffer, out: *mut Buffer);
    set_cooperative_level = 6(window: usize, level: u32);
    // IDirectSoundBuffer8
    get_current_position = 4(play: *mut u32, write: *mut u32);
    get_status = 9(status: *mut u32);
    lock = 11(offset: u32, bytes: u32, first: *mut *mut u8, first_bytes: *mut u32, second: *mut *mut u8,
        second_bytes: *mut u32, flags: u32);
    play = 12(reserved: u32, priority: u32, flags: u32);
    set_current_position = 13(offset: u32);
    set_volume = 15(volume: i32);
    set_frequency = 17(frequency: u32);
    stop = 18();
    unlock = 19(first: *const u8, first_bytes: u32, second: *const u8, second_bytes: u32);
}

/// `DSBUFFERDESC`
#[repr(C)]
pub struct Description {
    pub size: u32,
    pub flags: u32,
    pub bytes: u32,
    pub reserved: u32,
    pub format: *const u16,
    pub algorithm: [u32; 4],
}
