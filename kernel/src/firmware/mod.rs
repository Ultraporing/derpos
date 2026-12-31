//! Device firmware on request (#323, docs/linux-drivers.md). DerpOS ships none of it: the user downloads what the
//! hardware wants from linux-firmware, after reading and accepting its licence. `manifest` says which files exist and
//! what they hash to, `store` keeps them in `/firmware/` of the boot (or system) volume, `get` fetches them. All
//! bytes from the network or the disk are hostile until size and SHA-256 are those of the manifest.

pub mod get;
pub mod manifest;
pub mod store;

use alloc::string::String;
use alloc::vec::Vec;
pub use manifest::{Group, Item};

/// Does `text` fit `pattern`, in which `*` is any run of characters and `?` any one?
pub fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t, mut star, mut mark) = (0, 0, usize::MAX, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            (p, t) = (p + 1, t + 1);
        } else if p < pattern.len() && pattern[p] == b'*' {
            (star, mark) = (p, t);
            p += 1;
        } else if star != usize::MAX {
            mark += 1;
            (p, t) = (star + 1, mark);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

/// The names of the devices in the machine (USB ones only in a kernel with the Linux drivers, which could use them).
fn devices() -> Vec<String> {
    #[cfg(feature = "linux-drivers")]
    return crate::lx::devices();
    #[cfg(not(feature = "linux-drivers"))]
    {
        let mut names = Vec::new();
        crate::pci::for_each(|f| names.push(f.modalias()));
        names
    }
}

/// The groups that some device of this machine wants.
pub fn wanted() -> Vec<Group> {
    let devices = devices();
    let mut groups = manifest::groups();
    groups.retain(|g| g.devices.iter().any(|p| devices.iter().any(|d| glob(p.as_bytes(), d.as_bytes()))));
    groups
}

pub fn selftest() -> bool {
    let nic = b"pci:v000010ECd00008168sv00001043sd00008677bc02sc00i00";
    manifest::selftest()
        && glob(b"pci:v000010ECd00008168*", nic)
        && !glob(b"pci:v00001002d*bc03*", nic)
        && store::selftest()
}
