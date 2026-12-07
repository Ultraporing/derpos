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
    unused1: [Unused; 21], // AllocatePool .. UnloadImage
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

#[repr(C)]
pub struct Gop {
    unused: [Unused; 3],
    pub mode: *const GopMode,
}
