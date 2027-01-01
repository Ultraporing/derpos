//! groups

mod desktop;
mod devices;
mod security;
mod shell;
mod storage;

use super::*;

pub const PROGS: u8 = 1; // needs the demo stick (user.img) of the shared work dir

pub const COPY: u8 = 2; // gets its own copy of it in the group's work dir

pub const IMAGE: u8 = 4; // needs the Linux made image

pub const WEB: u8 = 8; // needs the web server

pub struct Group {
    pub name: &'static str,
    pub needs: u8,
    /// takes long: left out by --skip-heavy
    pub heavy: bool,
    /// rough run time in seconds, for the order of the queue only
    pub weight: u32,
    pub checks: &'static [&'static str],
    pub run: fn(&mut R),
}

/// One group is one set of boots; tests that can share a boot (same QEMU configuration, no state that one leaves
/// behind for the other) are in the same group and run one after the other in one VM.
///
/// The groups are defined in the submodules by topic; this list alone fixes their order (CI and the rerun of a failed
/// group go by it).
pub const GROUPS: &[Group] = &[
    shell::SHELL,
    shell::NATIVE,
    devices::LIMITS,
    devices::DOS,
    devices::DOS_DPMI,
    devices::DOS_NET,
    devices::VTX,
    devices::GUEST,
    desktop::GUI_DOS,
    shell::STICK,
    shell::HOSTILE_DISK,
    shell::TIME_SCRIPT,
    storage::DISK_BENCH,
    storage::BENCH_CONTROLLERS,
    storage::AUTOMOUNT,
    devices::MEDIA,
    storage::OSDETECT,
    devices::USB,
    shell::TEXT_EDIT,
    shell::HIGHLIGHT,
    shell::AUTOSTART,
    security::LUKS,
    security::LUKS2,
    security::LUKS_WRITE,
    security::BITLOCKER,
    security::DURESS,
    security::SCRUB,
    security::LOGIN,
    shell::KEYBOARD,
    shell::HEAVY_SMP16,
    storage::FS_AHCI,
    storage::FS_NVME,
    storage::DISK_RECOVERY,
    storage::FS_USB,
    storage::FS_UAS,
    storage::FS_4K,
    storage::EXT4_JOURNAL,
    storage::APFS,
    storage::FS_ROBUSTNESS,
    storage::FS_IMAGES,
    devices::DOS_SOUND,
    devices::SOUND,
    devices::NET,
    devices::NTP,
    devices::NET_CARDS,
    devices::NET_VIRTIO,
    devices::FIRMWARE,
    desktop::GUI_BGTERM,
    desktop::GUI_KEYS,
    desktop::GUI_SECOND,
    desktop::GUI_LAUNCH,
    desktop::GUI_WIN,
    desktop::GUI_FRAMES,
    desktop::GUI_BGOUT,
    desktop::GUI_TASKMGR,
    desktop::GUI_BLOCK,
    desktop::GUI_RESIZE,
    desktop::GUI_DND,
    desktop::GUI_EDITOR,
    desktop::GUI_RENAME,
    desktop::GUI_SETTINGS,
    devices::DISPLAY_VIRTIO,
    devices::CPU_MODELS,
    devices::CPU_ISA,
    devices::DEBUG,
    desktop::GUI_START,
    desktop::GUI_EXPLORER,
    desktop::GUI_LOCKED,
    desktop::GUI_CONTEXT,
    desktop::GUI_RUN_SCRIPT,
    desktop::GUI_UNLOCK,
    desktop::GUI_CONTEXT_RO,
    storage::VOLUMES,
    desktop::GUI_VOLUMES,
    desktop::GUI_SCROLLBAR,
    desktop::GUI_THEME,
    desktop::GUI_MARKS,
    desktop::GUI_EDITOR_NEW,
    desktop::GUI_EDITOR_APP,
    shell::TAB_COMPLETE,
    shell::CONSOLES,
    shell::MUX,
    storage::SYSTEM,
    storage::MIGRATE,
    desktop::GUI_TERMINALS,
    desktop::GUI_WAYLAND,
];
