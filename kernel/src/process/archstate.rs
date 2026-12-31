//! The system calls about processor state: `arch_prctl` (segment bases, permission for optional XSAVE components of
//! the program and of its guests, shadow stacks and CPUID faulting, which are not there) and protection keys
//! (`pkey_alloc`, `pkey_free`, `pkey_mprotect`).

use super::*;
use crate::cpu::features::{self, TILE_CONFIG, TILE_DATA};

const EPERM: i64 = -1;
const EOPNOTSUPP: i64 = -95;
const ENOSPC: i64 = -28;
const ENODEV: i64 = -19;
/// ARCH_SHSTK_SHSTK and ARCH_SHSTK_WRSS.
const SHSTK: u64 = 1;
const WRSS: u64 = 2;
/// Keys 1 to 15 can be allocated; 0 is every page's own.
const KEYS: u64 = 16;

/// The room a signal frame may need with the components of `mask`.
pub(super) fn signal_frame_size(mask: u64) -> u64 {
    features::size_of_mask(mask) as u64 + 1024
}

impl Process {
    /// ARCH_SET_GS, SET_FS, GET_FS, GET_GS; GET_XCOMP_SUPP, GET_XCOMP_PERM, REQ_XCOMP_PERM and the two for guests;
    /// GET_CPUID, SET_CPUID and ARCH_SHSTK_*, as Linux answers where the processor has neither.
    pub(super) fn arch_prctl(&mut self, code: u64, value: u64) -> i64 {
        match code {
            0x1001 | 0x1002 if value >= END => EPERM,
            0x1001 => {
                task::set_gs_base(value);
                0
            }
            0x1002 => {
                task::set_fs_base(value);
                0
            }
            0x1003 => self.put(value, &task::fs_base().to_le_bytes()),
            0x1004 => self.put(value, &cpu::gs_base_now().to_le_bytes()),
            0x1021 => self.put(value, &cpu::xsave_mask().to_le_bytes()),
            0x1022 => self.put(value, &task::permitted_state().to_le_bytes()),
            0x1023 => self.request_component(value, false),
            0x1024 => {
                let mask = cpu::xsave_mask() & !features::dynamic_mask() | self.guest_components;
                self.put(value, &mask.to_le_bytes())
            }
            0x1025 => self.request_component(value, true),
            // CPUID runs in programs, and there is no faulting to turn it off
            0x1011 => 1,
            0x1012 => ENODEV,
            0x5001..=0x5005 => self.shadow_stack(code, value),
            _ => EINVAL,
        }
    }

    /// Linux with user shadow stacks built in, on a processor without them: none can be switched on.
    fn shadow_stack(&mut self, code: u64, value: u64) -> i64 {
        match code {
            // ARCH_SHSTK_STATUS: nothing is on
            0x5005 => self.put(value, &0u64.to_le_bytes()),
            0x5003 => {
                self.shadow_locked |= value;
                0
            }
            0x5004 => EINVAL, // unlocking is for a tracer
            _ if value & self.shadow_locked != 0 => EPERM,
            _ if value.count_ones() > 1 => EINVAL,
            _ if value & (SHSTK | WRSS) != 0 => EOPNOTSUPP,
            _ => EINVAL,
        }
    }

    /// Only tile data is asked for one by one, as on Linux; `guest`: for the guests the program will run.
    fn request_component(&mut self, number: u64, guest: bool) -> i64 {
        // as Linux: not a state component at all, or one that needs no permission
        if number >= 20 {
            return EINVAL;
        }
        if number != u64::from(TILE_DATA.trailing_zeros()) {
            return EOPNOTSUPP;
        }
        if cpu::xsave_mask() & TILE_DATA == 0 {
            return EOPNOTSUPP;
        }
        if guest {
            self.guest_components |= TILE_CONFIG | TILE_DATA;
            return 0;
        }
        // a signal stack set up before has to hold the larger frames
        let needed = signal_frame_size(task::permitted_state() | TILE_DATA);
        if self.signal_stack.is_some_and(|(_, size)| size < needed) {
            return ENOSPC;
        }
        task::permit_state(TILE_CONFIG | TILE_DATA);
        0
    }

    fn key_allocated(&self, key: u64) -> bool {
        key == 0 || key < KEYS && self.keys >> key & 1 != 0
    }

    pub(super) fn pkey_alloc(&mut self, flags: u64, rights: u64) -> i64 {
        // PKEY_DISABLE_ACCESS 1, PKEY_DISABLE_WRITE 2
        if flags != 0 || rights & !3 != 0 {
            return EINVAL;
        }
        let free = (1..KEYS).find(|&key| !self.key_allocated(key));
        let Some(key) = free.filter(|_| features::protection_keys()) else { return ENOSPC };
        self.keys |= 1 << key;
        set_key_rights(key, rights);
        key as i64
    }

    pub(super) fn pkey_free(&mut self, key: u64) -> i64 {
        if key == 0 || !self.key_allocated(key) {
            return EINVAL;
        }
        self.keys &= !(1 << key);
        0
    }

    /// `mprotect` that also gives the pages a key; key -1 leaves theirs.
    pub(super) fn pkey_mprotect(&mut self, address: u64, length: u64, protection: u64, key: u64) -> i64 {
        if key as i32 == -1 {
            return self.protect(address, length, protection);
        }
        let key = u64::from(key as u32);
        if !features::protection_keys() || !self.key_allocated(key) {
            return EINVAL;
        }
        self.protect_keyed(address, length, protection, Some(key))
    }
}

/// The two bits of `key` in the running thread's PKRU.
fn set_key_rights(key: u64, rights: u64) {
    let shift = key * 2;
    let value = features::rdpkru() & !(3 << shift) | (rights as u32) << shift;
    features::wrpkru(value);
}
