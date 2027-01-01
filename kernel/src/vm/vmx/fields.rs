//! VMCS field encodings (Intel SDM volume 3, appendix B; checked against Linux `asm/vmx.h`).

/// Segment `i` (0 ES, 1 CS, 2 SS, 3 DS, 4 FS, 5 GS, 6 GDTR, 7 LDTR, 8 IDTR, 9 TR) has these fields; the tables
/// (6 and 8) have base and limit only.
pub const SELECTOR: [u64; 10] = [0x800, 0x802, 0x804, 0x806, 0x808, 0x80A, 0, 0x80C, 0, 0x80E];
pub const LIMIT: [u64; 10] = [0x4800, 0x4802, 0x4804, 0x4806, 0x4808, 0x480A, 0x4810, 0x480C, 0x4812, 0x480E];
pub const RIGHTS: [u64; 10] = [0x4814, 0x4816, 0x4818, 0x481A, 0x481C, 0x481E, 0, 0x4820, 0, 0x4822];
pub const BASE: [u64; 10] = [0x6806, 0x6808, 0x680A, 0x680C, 0x680E, 0x6810, 0x6816, 0x6812, 0x6818, 0x6814];

pub const HOST_SELECTORS: [u64; 7] = [0xC00, 0xC02, 0xC04, 0xC06, 0xC08, 0xC0A, 0xC0C]; // ES CS SS DS FS GS TR

pub const IO_BITMAP_A: u64 = 0x2000;
pub const IO_BITMAP_B: u64 = 0x2002;
pub const MSR_BITMAP: u64 = 0x2004;
pub const EPT_POINTER: u64 = 0x201A;
pub const GUEST_PHYSICAL_ADDRESS: u64 = 0x2400;
pub const LINK_POINTER: u64 = 0x2800;
pub const GUEST_DEBUGCTL: u64 = 0x2802;
pub const GUEST_PAT: u64 = 0x2804;
pub const GUEST_EFER: u64 = 0x2806;
pub const GUEST_PDPTE: [u64; 4] = [0x280A, 0x280C, 0x280E, 0x2810];
pub const HOST_PAT: u64 = 0x2C00;
pub const HOST_EFER: u64 = 0x2C02;

pub const PIN_CONTROLS: u64 = 0x4000;
pub const PRIMARY_CONTROLS: u64 = 0x4002;
pub const EXCEPTION_BITMAP: u64 = 0x4004;
pub const PAGE_FAULT_MASK: u64 = 0x4006;
pub const PAGE_FAULT_MATCH: u64 = 0x4008;
pub const CR3_TARGET_COUNT: u64 = 0x400A;
pub const EXIT_CONTROLS: u64 = 0x400C;
pub const EXIT_MSR_STORE_COUNT: u64 = 0x400E;
pub const EXIT_MSR_LOAD_COUNT: u64 = 0x4010;
pub const ENTRY_CONTROLS: u64 = 0x4012;
pub const ENTRY_MSR_LOAD_COUNT: u64 = 0x4014;
pub const ENTRY_EVENT: u64 = 0x4016;
pub const ENTRY_ERROR_CODE: u64 = 0x4018;
pub const ENTRY_LENGTH: u64 = 0x401A;
pub const SECONDARY_CONTROLS: u64 = 0x401E;

pub const INSTRUCTION_ERROR: u64 = 0x4400;
pub const EXIT_REASON: u64 = 0x4402;
pub const EXIT_EVENT: u64 = 0x4404;
pub const EXIT_ERROR_CODE: u64 = 0x4406;
pub const CUT_EVENT: u64 = 0x4408; // IDT-vectoring information
pub const CUT_ERROR_CODE: u64 = 0x440A;
pub const EXIT_LENGTH: u64 = 0x440C;

pub const GUEST_INTERRUPTIBILITY: u64 = 0x4824;
pub const GUEST_ACTIVITY: u64 = 0x4826;
pub const GUEST_SYSENTER_CS: u64 = 0x482A;
pub const PREEMPTION_TIMER_VALUE: u64 = 0x482E;
pub const HOST_SYSENTER_CS: u64 = 0x4C00;

pub const CR0_MASK: u64 = 0x6000;
pub const CR4_MASK: u64 = 0x6002;
pub const CR0_SHADOW: u64 = 0x6004;
pub const CR4_SHADOW: u64 = 0x6006;
pub const EXIT_QUALIFICATION: u64 = 0x6400;

pub const GUEST_CR0: u64 = 0x6800;
pub const GUEST_CR3: u64 = 0x6802;
pub const GUEST_CR4: u64 = 0x6804;
pub const GUEST_DR7: u64 = 0x681A;
pub const GUEST_RSP: u64 = 0x681C;
pub const GUEST_RIP: u64 = 0x681E;
pub const GUEST_RFLAGS: u64 = 0x6820;
pub const GUEST_PENDING_DEBUG: u64 = 0x6822;
pub const GUEST_SYSENTER_ESP: u64 = 0x6824;
pub const GUEST_SYSENTER_EIP: u64 = 0x6826;

pub const HOST_CR0: u64 = 0x6C00;
pub const HOST_CR3: u64 = 0x6C02;
pub const HOST_CR4: u64 = 0x6C04;
pub const HOST_FS_BASE: u64 = 0x6C06;
pub const HOST_GS_BASE: u64 = 0x6C08;
pub const HOST_TR_BASE: u64 = 0x6C0A;
pub const HOST_GDTR_BASE: u64 = 0x6C0C;
pub const HOST_IDTR_BASE: u64 = 0x6C0E;
pub const HOST_SYSENTER_ESP: u64 = 0x6C10;
pub const HOST_SYSENTER_EIP: u64 = 0x6C12;
pub const HOST_RSP: u64 = 0x6C14;
pub const HOST_RIP: u64 = 0x6C16;
