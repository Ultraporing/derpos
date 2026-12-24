//! Minimal UEFI definitions: only what DerpOS uses.

pub type Status = usize;
pub type Handle = *mut core::ffi::c_void;
type Unused = *const core::ffi::c_void;

pub const CONVENTIONAL_MEMORY: u32 = 7;

pub fn is_error(s: Status) -> bool {
    s >> 63 != 0
}

#[repr(C)]
#[derive(PartialEq)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub const GLOBAL_VARIABLE_GUID: Guid =
    Guid(0x8be4df61, 0x93ca, 0x11d2, [0xaa, 0x0d, 0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c]);
pub const GOP_GUID: Guid = Guid(0x9042a9de, 0x23dc, 0x4a38, [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a]);
pub const ACPI_20_GUID: Guid = Guid(0x8868e871, 0xe4f1, 0x11d3, [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81]);
pub const ACPI_10_GUID: Guid = Guid(0xeb9d2d30, 0x2d88, 0x11d3, [0x9a, 0x16, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d]);

#[repr(C)]
pub struct TableHeader {
    signature: u64,
    revision: u32,
    size: u32,
    crc: u32,
    reserved: u32,
}

#[repr(C)]
pub struct MemoryDescriptor {
    pub kind: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub pages: u64,
    pub attribute: u64,
}

#[repr(C)]
pub struct BootServices {
    header: TableHeader,
    unused0: [Unused; 4], // RaiseTPL .. FreePages
    pub get_memory_map: extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status,
    unused1: [Unused; 11], // AllocatePool .. ReinstallProtocolInterface, UninstallProtocolInterface
    pub handle_protocol: extern "efiapi" fn(Handle, *const Guid, *mut *mut core::ffi::c_void) -> Status,
    unused1b: [Unused; 9], // Reserved .. UnloadImage
    pub exit_boot_services: extern "efiapi" fn(Handle, usize) -> Status,
    unused2: Unused, // GetNextMonotonicCount
    pub stall: extern "efiapi" fn(usize) -> Status,
    unused3: [Unused; 8], // SetWatchdogTimer .. LocateHandleBuffer
    pub locate_protocol: extern "efiapi" fn(*const Guid, Unused, *mut *mut core::ffi::c_void) -> Status,
}

#[repr(C)]
pub struct RuntimeServices {
    header: TableHeader,
    unused0: [Unused; 6], // GetTime .. ConvertPointer
    // name, vendor, attributes (optional), data size, data
    pub get_variable: extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut u8) -> Status,
    unused1: [Unused; 3], // GetNextVariableName .. GetNextHighMonotonicCount
    pub reset_system: extern "efiapi" fn(u32, Status, usize, Unused), // should not return, but some firmware does
}

pub const RESET_COLD: u32 = 0;
pub const RESET_SHUTDOWN: u32 = 2;

#[repr(C)]
pub struct SystemTable {
    header: TableHeader,
    vendor: Unused,
    revision: u32,
    con_in_handle: Handle,
    con_in: Unused,
    con_out_handle: Handle,
    con_out: Unused,
    std_err_handle: Handle,
    std_err: Unused,
    pub runtime: *const RuntimeServices,
    pub boot: *const BootServices,
    pub table_entries: usize,
    pub configuration_table: *const ConfigurationTable,
}

#[repr(C)]
pub struct ConfigurationTable {
    pub guid: Guid,
    pub table: *const core::ffi::c_void,
}

#[repr(C)]
pub struct GopModeInfo {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub pixel_format: u32, // 0 = RGB, 1 = BGR
    pub masks: [u32; 4],
    pub stride: u32,
}

#[repr(C)]
pub struct GopMode {
    pub max_mode: u32,
    pub mode: u32,
    pub info: *const GopModeInfo,
    pub info_size: usize,
    pub fb_base: u64,
    pub fb_size: usize,
}

pub const FILE_SYSTEM_GUID: Guid = Guid(0x964e5b22, 0x6459, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);

#[repr(C)]
pub struct Gop {
    pub query_mode: extern "efiapi" fn(*mut Gop, u32, *mut usize, *mut *const GopModeInfo) -> Status,
    pub set_mode: extern "efiapi" fn(*mut Gop, u32) -> Status,
    unused: Unused, // Blt
    pub mode: *const GopMode,
}

pub const LOADED_IMAGE_GUID: Guid = Guid(0x5b1b31a1, 0x9562, 0x11d2, [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
pub const DEVICE_PATH_GUID: Guid = Guid(0x09576e91, 0x6d3f, 0x11d2, [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);

#[repr(C)]
struct LoadedImage {
    revision: u32,
    parent: Handle,
    system_table: *const core::ffi::c_void,
    device: Handle,
    file_path: *const core::ffi::c_void,
    reserved: *const core::ffi::c_void,
    load_options_size: u32,
    load_options: *const core::ffi::c_void,
    image_base: *const u8,
}

/// The partition the firmware loaded the kernel from (the hard drive node of its device path).
#[derive(Clone, Copy, Debug)]
pub struct BootPart {
    pub number: u32,
    /// First sector and size, in sectors of the disk as the firmware counts them.
    pub start: u64,
    pub sectors: u64,
    /// GUID (type 2) or 4 byte disk signature (type 1) of the partition's entry or disk; type 0: none.
    pub signature: [u8; 16],
    pub signature_type: u8,
}

/// Where the kernel was loaded from; known after `find_boot_partition`.
pub static BOOT_PART: crate::sync::Lock<Option<BootPart>> = crate::sync::Lock::new(None);

/// Where the firmware loaded the kernel image (it varies with firmware and memory layout): for the debugger's slide.
pub fn image_base(boot: &BootServices, image: Handle) -> Option<u64> {
    let mut loaded: *mut core::ffi::c_void = core::ptr::null_mut();
    if is_error((boot.handle_protocol)(image, &LOADED_IMAGE_GUID, &mut loaded)) || loaded.is_null() {
        return None;
    }
    // SAFETY: the firmware's LoadedImage protocol of this image
    unsafe { loaded.cast::<LoadedImage>().as_ref() }.map(|l| l.image_base as u64)
}

/// The device `image` was loaded from.
pub fn boot_device(boot: &BootServices, image: Handle) -> Option<Handle> {
    let mut loaded: *mut core::ffi::c_void = core::ptr::null_mut();
    if is_error((boot.handle_protocol)(image, &LOADED_IMAGE_GUID, &mut loaded)) || loaded.is_null() {
        return None;
    }
    let device = unsafe { (*(loaded as *const LoadedImage)).device };
    (!device.is_null()).then_some(device)
}

/// Asks the firmware, before `exit_boot_services`, which partition `image` was loaded from and remembers it:
/// the settings file belongs on that EFI system partition. The device path is walked with a bound.
pub fn find_boot_partition(boot: &BootServices, image: Handle) {
    let Some(device) = boot_device(boot, image) else { return };
    let mut path: *mut core::ffi::c_void = core::ptr::null_mut();
    if is_error((boot.handle_protocol)(device, &DEVICE_PATH_GUID, &mut path)) || path.is_null() {
        return;
    }
    let mut node = path as *const u8;
    for _ in 0..32 {
        // every node: type, subtype, length (2 bytes, little endian); type 0x7F ends the path
        let head = unsafe { core::slice::from_raw_parts(node, 4) };
        let length = u16::from_le_bytes([head[2], head[3]]) as usize;
        if head[0] == 0x7F || length < 4 {
            return;
        }
        if head[0] == 4 && head[1] == 1 && length >= 42 {
            let b = unsafe { core::slice::from_raw_parts(node, length) };
            let le64 = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]));
            *BOOT_PART.lock() = Some(BootPart {
                number: u32::from_le_bytes(b[4..8].try_into().unwrap_or([0; 4])),
                start: le64(8),
                sectors: le64(16),
                signature: b[24..40].try_into().unwrap_or([0; 16]),
                signature_type: b[41],
            });
        }
        node = unsafe { node.add(length) };
    }
}
