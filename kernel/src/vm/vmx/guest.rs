//! The guest's state as `Vmx` keeps it: written into the VMCS before every entry and read back after it.

use super::caps::{read, write};
use super::fields::*;

/// Bit 16 of the access rights: the register holds nothing.
pub const UNUSABLE: u32 = 1 << 16;
pub const CR0_NE: u64 = 1 << 5;
/// CR4 bits that are the host's: VMXE (on for every guest), SMXE, CET, PKS. A guest that sets one gets #GP. PKE is
/// the guest's where the host has protection keys: PKRU is swapped with the other registers.
pub const CR4_HIDDEN: u64 = 1 << 13 | 1 << 14 | 1 << 23 | 1 << 24;
pub const CR4_PKE: u64 = 1 << 22;
pub const CR4_VMXE: u64 = 1 << 13;

#[derive(Clone, Copy, Default)]
pub struct Segment {
    pub selector: u16,
    pub rights: u32,
    pub limit: u32,
    pub base: u64,
}

#[derive(Default)]
pub struct Guest {
    pub rax: u64,
    pub rip: u64,
    pub rsp: u64,
    pub rflags: u64,
    /// As the CPU runs it: NE is always set, `ne` is what the guest believes.
    pub cr0: u64,
    pub ne: bool,
    pub cr2: u64,
    pub cr3: u64,
    /// As the CPU runs it, VMXE set.
    pub cr4: u64,
    pub efer: u64,
    pub pat: u64,
    pub dr6: u64,
    pub dr7: u64,
    pub segments: [Segment; 10],
    pub interruptibility: u32,
    pub activity: u32,
    pub pending_debug: u64,
    pub pdpte: [u64; 4],
    pub sysenter: [u64; 3],
    /// See `entry::SWAPPED`.
    pub msrs: [u64; 5],
}

impl Guest {
    /// A processor in real mode.
    pub fn reset() -> Guest {
        // ES, CS, SS, DS, FS, GS, GDTR, LDTR, IDTR, TR; TR is a busy 32 bit TSS, LDTR an empty LDT
        let rights = [0x93, 0x9B, 0x93, 0x93, 0x93, 0x93, 0, 0x82, 0, 0x8B];
        Guest {
            rflags: 2,
            cr0: 0x10 | CR0_NE,
            ne: true,
            cr4: CR4_VMXE,
            pat: 0x0007_0406_0007_0406,
            dr6: 0xFFFF_0FF0,
            dr7: 0x400,
            segments: rights.map(|rights| Segment { rights, limit: 0xFFFF, ..Segment::default() }),
            ..Guest::default()
        }
    }

    pub fn store(&self) {
        for (i, s) in self.segments.iter().enumerate() {
            write(LIMIT[i], s.limit.into());
            write(BASE[i], s.base);
            if RIGHTS[i] != 0 {
                write(SELECTOR[i], s.selector.into());
                write(RIGHTS[i], s.rights.into());
            }
        }
        for (field, value) in GUEST_PDPTE.into_iter().zip(self.pdpte) {
            write(field, value);
        }
        for (field, value) in [
            (GUEST_CR0, self.cr0),
            (GUEST_CR3, self.cr3),
            (GUEST_CR4, self.cr4),
            (CR0_SHADOW, if self.ne { self.cr0 } else { self.cr0 & !CR0_NE }),
            (CR4_SHADOW, 0),
            (GUEST_RSP, self.rsp),
            (GUEST_RIP, self.rip),
            (GUEST_RFLAGS, self.rflags),
            (GUEST_EFER, self.efer),
            (GUEST_PAT, self.pat),
            (GUEST_DR7, self.dr7),
            (GUEST_DEBUGCTL, 0),
            (GUEST_INTERRUPTIBILITY, self.interruptibility.into()),
            (GUEST_ACTIVITY, self.activity.into()),
            (GUEST_PENDING_DEBUG, self.pending_debug),
            (GUEST_SYSENTER_CS, self.sysenter[0]),
            (GUEST_SYSENTER_ESP, self.sysenter[1]),
            (GUEST_SYSENTER_EIP, self.sysenter[2]),
            (LINK_POINTER, u64::MAX),
        ] {
            write(field, value);
        }
    }

    pub fn load(&mut self) {
        for (i, s) in self.segments.iter_mut().enumerate() {
            (s.limit, s.base) = (read(LIMIT[i]) as u32, read(BASE[i]));
            if RIGHTS[i] != 0 {
                (s.selector, s.rights) = (read(SELECTOR[i]) as u16, read(RIGHTS[i]) as u32);
            }
        }
        self.pdpte = GUEST_PDPTE.map(read);
        self.cr0 = read(GUEST_CR0);
        self.cr3 = read(GUEST_CR3);
        self.cr4 = read(GUEST_CR4);
        self.rsp = read(GUEST_RSP);
        self.rip = read(GUEST_RIP);
        self.rflags = read(GUEST_RFLAGS);
        self.efer = read(GUEST_EFER);
        self.pat = read(GUEST_PAT);
        self.dr7 = read(GUEST_DR7);
        self.interruptibility = read(GUEST_INTERRUPTIBILITY) as u32;
        self.activity = read(GUEST_ACTIVITY) as u32;
        self.pending_debug = read(GUEST_PENDING_DEBUG);
        self.sysenter = [GUEST_SYSENTER_CS, GUEST_SYSENTER_ESP, GUEST_SYSENTER_EIP].map(read);
    }
}
