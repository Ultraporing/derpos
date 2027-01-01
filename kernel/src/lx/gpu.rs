//! Linux's DRM drivers as the display (#321) and NVIDIA's modules (#328): virtio-gpu or amdgpu with the DRM core, loaded as modules like the network
//! drivers (from the image, else from the signed set of the boot volume), and DerpOS's in-kernel DRM client
//! (lx/gpu/kms.c) that gives DerpOS a framebuffer. Loaded on request (`display linux`), never twice.

use super::disk;
use super::load::{Module, Symbols};
use super::threads::Layer;
use crate::println;
use crate::sync::Mutex;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, Ordering};

/// The sets of modules, each in the order they are loaded: each needs only the layer and those before it (lx/build.sh
/// checks the order of the whole list, which both are parts of).
const VIRTIO: &[&str] = &[
    "lxgpu",
    "virtio_ring",
    "virtio",
    "virtio_pci_modern_dev",
    "virtio_pci_legacy_dev",
    "virtio_pci",
    "virtio_dma_buf",
    "drm_panel_orientation_quirks",
    "i2c-core",
    "drm",
    "drm_shmem_helper",
    "drm_kms_helper",
    "derpkms",
    "virtio-gpu",
];
const AMD: &[&str] = &[
    "lxgpu",
    "drm_panel_orientation_quirks",
    "i2c-core",
    "drm",
    "drm_kms_helper",
    "derpkms",
    "drm_panel_backlight_quirks",
    "i2c-algo-bit",
    "backlight",
    "hwmon",
    "drm_buddy",
    "drm_exec",
    "drm_suballoc_helper",
    "gpu-sched",
    "ttm",
    "drm_display_helper",
    "drm_ttm_helper",
    "amdxcp",
    "amdgpu",
    "derpttm",
];
/// NVIDIA's open modules (#328) with what they sit on; the four of NVIDIA are built by `derptool lxbuild nvidia`, never
/// part of an image unless the builder asks for it (`DERP_LX_NVIDIA`), else from a signed set of the boot volume.
const NVIDIA: &[&str] = &[
    "lxgpu",
    "drm_panel_orientation_quirks",
    "i2c-core",
    "drm",
    "drm_kms_helper",
    "derpkms", // its `drm_client_setup`, which nvidia-drm calls
    "drm_panel_backlight_quirks",
    "backlight",
    "drm_display_helper",
    "lxnv",
    "nvidia",
    "nvidia-modeset",
    "nvidia-drm",
    "nvidia-uvm",
];
/// Intel's two drivers (#321): i915 takes the chips up to Arrow Lake and the first add-in cards, xe the newer ones; each
/// says itself which devices are its own.
const INTEL: &[&str] = &[
    "lxgpu",
    "drm_panel_orientation_quirks",
    "i2c-core",
    "i2c-algo-bit",
    "drm",
    "drm_kms_helper",
    "derpkms",
    "lxintel",
    "drm_panel_backlight_quirks",
    "backlight",
    "hwmon",
    "intel-gtt",
    "drm_buddy",
    "drm_exec",
    "drm_suballoc_helper",
    "gpu-sched",
    "ttm",
    "drm_display_helper",
    "drm_ttm_helper",
    "drm_gpuvm",
    "drm_gpusvm_helper",
    "i915",
    "derpi915",
    "xe",
    "derpxe",
];
/// The virtio-gpu, as the start of its PCI name.
pub const DEVICE: &str = "pci:v00001AF4d00001050";
/// An AMD card's PCI name starts with this; which of them amdgpu drives it says itself.
pub const AMD_DEVICE: &str = "pci:v00001002";

/// Intel's PCI name starts with this; only its display functions are graphics.
pub const INTEL_DEVICE: &str = "pci:v00008086";

/// NVIDIA's PCI name starts with this; its cards also have functions (audio, USB) that are not the display.
pub const NVIDIA_DEVICE: &str = "pci:v000010DE";

/// The driver sets a machine can have.
#[derive(Clone, Copy, PartialEq)]
pub enum Set {
    Virtio,
    Amd,
    Intel,
    Nvidia,
}

impl Set {
    /// Is a GPU among `devices` (their PCI names) that this set drives?
    fn present(self, devices: &[String]) -> bool {
        devices.iter().any(|d| match self {
            Set::Virtio => d.starts_with(DEVICE),
            Set::Amd => d.starts_with(AMD_DEVICE),
            Set::Intel => d.starts_with(INTEL_DEVICE) && d.contains("bc03"),
            Set::Nvidia => d.starts_with(NVIDIA_DEVICE) && d.contains("bc03"),
        })
    }

    fn modules(self) -> &'static [&'static str] {
        match self {
            Set::Virtio => VIRTIO,
            Set::Amd => AMD,
            Set::Intel => INTEL,
            Set::Nvidia => NVIDIA,
        }
    }
}
/// Screens and sizes a display reports that are looked at.
const MAX_SCREENS: usize = 16;
const MAX_MODES: usize = 256;

/// Is the module `name` (with or without `.ko`) one of a set?
pub fn owns(name: &str) -> bool {
    let name = name.strip_suffix(".ko").unwrap_or(name);
    [VIRTIO, AMD, INTEL, NVIDIA].iter().any(|set| set.contains(&name))
}

/// Is the module `name` (with or without `.ko`) in a set for a GPU that is among `devices`?
pub fn serves(name: &str, devices: &[String]) -> bool {
    let name = name.strip_suffix(".ko").unwrap_or(name);
    [Set::Virtio, Set::Amd, Set::Intel, Set::Nvidia]
        .into_iter()
        .any(|s| s.modules().contains(&name) && s.present(devices))
}

/// The vendor of the card the firmware's picture is on.
pub fn drawn_by() -> Option<u16> {
    super::hw::boot_vendor()
}

/// `struct lx_kms_mode` (lx/derp.h).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Picture {
    /// The pixels (XRGB8888), an address every address space of the kernel shows.
    pub pixels: u64,
    pub width: u32,
    pub height: u32,
    /// Bytes of a row.
    pub pitch: u32,
}

/// The display client's entry points.
#[derive(Clone, Copy)]
struct Kms {
    layer: Layer,
    ready: extern "sysv64" fn() -> i32,
    show: extern "sysv64" fn(u32, u32, *mut Picture) -> i32,
    flush: extern "sysv64" fn(u32, u32, u32, u32) -> i32,
    modes: extern "sysv64" fn(*mut u32, i32) -> i32,
    screens: extern "sysv64" fn(*mut u32, i32) -> i32,
    selftest: extern "sysv64" fn(),
}

enum State {
    Unloaded,
    /// A module set that failed half way may have left pointers to itself behind: it is not tried again.
    Failed,
    Loaded(Kms),
}

static STATE: Mutex<State> = Mutex::new(State::Unloaded);

/// The set, relocated but with nothing run yet: a failure up to here leaves the device alone and may be tried again.
fn prepare(set: Set) -> Result<(Layer, Symbols, Vec<(&'static str, Module)>), String> {
    let mut found = disk::verified_named(set.modules());
    let mut files = Vec::new();
    for &name in set.modules() {
        let signed = found.iter().position(|(n, _)| n.strip_suffix(".ko") == Some(name)).map(|i| found.swap_remove(i));
        match (disk::image(name), signed) {
            (Some(file), _) => files.push((name, file.to_vec())),
            (None, Some((_, file))) => files.push((name, file)),
            (None, None) => return Err(alloc::format!("{name}.ko is neither in the image nor in a signed set")),
        }
    }
    let (layer, mut symbols) = super::emulation::get()?;
    let _code = layer.code();
    let mut modules = Vec::new();
    for (name, file) in &files {
        modules.push((*name, Module::load(file, &mut symbols).map_err(|e| alloc::format!("{name}: {e}"))?));
    }
    drop(_code);
    Ok((layer, symbols, modules))
}

/// Runs the modules' start functions; from the first one on the device is Linux's.
fn run(layer: Layer, symbols: Symbols, modules: Vec<(&'static str, Module)>) -> Result<Kms, String> {
    let _code = layer.code();
    start_modules(modules)?;
    let address = |name: &str| symbols.get(name).map(|&a| a as usize).ok_or("the display client is incomplete");
    // SAFETY: lx/derp.h declares these functions with these signatures
    let kms = unsafe {
        use core::mem::transmute;
        Kms {
            layer,
            ready: transmute::<usize, extern "sysv64" fn() -> i32>(address("lx_kms_ready")?),
            show: transmute::<usize, extern "sysv64" fn(u32, u32, *mut Picture) -> i32>(address("lx_kms_show")?),
            flush: transmute::<usize, extern "sysv64" fn(u32, u32, u32, u32) -> i32>(address("lx_kms_flush")?),
            modes: transmute::<usize, extern "sysv64" fn(*mut u32, i32) -> i32>(address("lx_kms_modes")?),
            screens: transmute::<usize, extern "sysv64" fn(*mut u32, i32) -> i32>(address("lx_kms_screens")?),
            selftest: transmute::<usize, extern "sysv64" fn()>(address("lx_kms_selftest")?),
        }
    };
    if (kms.ready)() == 0 {
        return Err(String::from("no display device was registered"));
    }
    super::dri::connect(layer, &symbols)?;
    Ok(kms)
}

fn kms() -> Option<Kms> {
    match *STATE.lock() {
        State::Loaded(kms) => Some(kms),
        _ => None,
    }
}

/// The PCI vendor whose display functions `load_only` keeps from the drivers, 0: none. Never cleared: the set it loaded is not
/// used to drive anything.
static WITHHELD: AtomicU16 = AtomicU16::new(0);

/// Whether the function of this vendor and class is kept from the drivers (`dk_pci_taken`): only a display function,
/// so that the vendor's network cards and other parts stay with their drivers.
pub fn withheld(vendor: u16, class: u8) -> bool {
    class == 0x03 && WITHHELD.load(Ordering::Acquire) == vendor
}

/// Loads every module of the set, once per start of the system; nothing is run yet.
fn take_set(set: Set) -> Result<(Layer, Symbols, Vec<(&'static str, Module)>), String> {
    let mut state = STATE.lock();
    if !matches!(*state, State::Unloaded) {
        return Err(String::from("the drivers are loaded once per start"));
    }
    let prepared = prepare(set)?;
    *state = State::Failed; // the set is in memory: `display linux` would not load it again
    Ok(prepared)
}

/// The test `name` of a module that just started, which takes nothing and returns nothing.
fn test_of(symbols: &Symbols, name: &str) -> Result<extern "sysv64" fn(), String> {
    let at = *symbols.get(name).ok_or("the self test is missing")?;
    // SAFETY: lx/derp.h: these tests are `void f(void)`
    Ok(unsafe { core::mem::transmute::<usize, extern "sysv64" fn()>(at as usize) })
}

/// Loads every module of the set and runs their start functions without a device to take (`lxmod gpu`, `lxmod intel`,
/// tests of the layer): the drivers are not shown a card that is in the machine. Then the layer's self test of `set`.
pub fn load_only(set: Set) -> Result<(), String> {
    let (vendor, test) = match set {
        Set::Intel => (0x8086, "lx_intel_selftest"),
        _ => (0x1002, "lx_gpu_selftest"),
    };
    let (layer, symbols, modules) = take_set(set)?;
    WITHHELD.store(vendor, Ordering::Release);
    let _code = layer.code();
    start_modules(modules)?;
    test_of(&symbols, test)?();
    Ok(())
}

/// `lxmod nvidia`: the layer's test, then NVIDIA's modules. Without `card` no NVIDIA function is given to them, so the
/// first one finds no GPU and says so; with `card` they probe it, and its device files are opened.
pub fn load_nvidia(card: bool) -> Result<(), String> {
    let (layer, symbols, mut modules) = take_set(Set::Nvidia)?;
    if !card {
        WITHHELD.store(0x10DE, Ordering::Release);
    }
    let _code = layer.code();
    let own = modules.iter().position(|(name, _)| name.starts_with("nvidia")).unwrap_or(modules.len());
    let nvidia = modules.split_off(own);
    start_modules(modules)?;
    test_of(&symbols, "lx_nv_selftest")?();
    // the later ones use what the first one set up, so they start only after it did
    start_modules(nvidia)?;
    if card {
        test_of(&symbols, "lx_nv_card_test")?();
    }
    Ok(())
}

/// Runs each module's start function.
fn start_modules(modules: Vec<(&'static str, Module)>) -> Result<(), String> {
    for (name, module) in modules {
        // SAFETY: the module is part of the signed kernel image or of a set the owner's key signed, and
        // `init_module` takes nothing
        let result = if module.has("init_module") { unsafe { module.run("init_module") } } else { Ok(0) };
        core::mem::forget(module);
        match result {
            Ok(0) => {}
            Ok(e) => return Err(alloc::format!("{name} did not start ({e})")),
            Err(e) => return Err(alloc::format!("{name}: {e}")),
        }
    }
    Ok(())
}

/// Loads the drivers; afterwards `show` gives a framebuffer. `release` is called once the whole set is in memory, to
/// give up the device before the first module starts. The drivers take the device once per start of the system: after
/// the screen was taken from them it was reset under their feet, and they know nothing of that.
pub fn start(set: Set, release: impl FnOnce()) -> Result<(), String> {
    let mut state = STATE.lock();
    match *state {
        State::Loaded(_) => {
            Err(String::from("the device was reset since; Linux's driver takes it again after a restart"))
        }
        State::Failed => Err(String::from("the drivers failed before; they are not loaded twice")),
        State::Unloaded => match prepare(set).and_then(|(layer, symbols, modules)| {
            release();
            *state = State::Failed; // unless every module starts
            run(layer, symbols, modules)
        }) {
            Ok(kms) => {
                *state = State::Loaded(kms);
                Ok(())
            }
            Err(e) => Err(e),
        },
    }
}

/// A new picture of this size (0, 0: the display's own) on the screens.
pub fn show(width: u32, height: u32) -> Option<Picture> {
    let kms = kms()?;
    let mut picture = Picture::default();
    let _code = kms.layer.code();
    let result = (kms.show)(width, height, &mut picture);
    if result != 0 {
        println!("display: the Linux driver did not take {width}x{height} ({result})");
        return None;
    }
    let row = picture.width.checked_mul(4)?;
    let size = crate::virtio::gpu::usable(picture.width, picture.height);
    // a picture in a card's own memory is named by its physical address: the kernel's roots have no lower half
    if picture.pixels != 0 && picture.pixels < crate::phys::BASE {
        picture.pixels = crate::phys::phys_to_virt(picture.pixels);
    }
    (size && picture.pixels != 0 && picture.pitch >= row && picture.pitch % 4 == 0).then_some(picture)
}

/// Sends a rectangle of the picture to the screens.
pub fn flush(x: u32, y: u32, width: u32, height: u32) -> bool {
    kms().is_some_and(|kms| {
        let _code = kms.layer.code();
        (kms.flush)(x, y, width, height) == 0
    })
}

/// The sizes the screens offer.
pub fn modes() -> Vec<(u32, u32)> {
    let Some(kms) = kms() else { return Vec::new() };
    let mut pairs = vec![0u32; 2 * MAX_MODES];
    let _code = kms.layer.code();
    let count = ((kms.modes)(pairs.as_mut_ptr(), MAX_MODES as i32).max(0) as usize).min(MAX_MODES);
    pairs.chunks_exact(2).take(count).map(|p| (p[0], p[1])).collect()
}

/// The screens: (width, height, connected).
pub fn screens() -> Vec<(u32, u32, bool)> {
    let Some(kms) = kms() else { return Vec::new() };
    let mut triples = [0u32; 3 * MAX_SCREENS];
    let _code = kms.layer.code();
    let count = ((kms.screens)(triples.as_mut_ptr(), MAX_SCREENS as i32).max(0) as usize).min(MAX_SCREENS);
    triples.chunks_exact(3).take(count).map(|t| (t[0], t[1], t[2] != 0)).collect()
}

/// Fences, reservations and page flips; the results are printed by the drivers. False without loaded drivers.
pub fn selftest() -> bool {
    kms().is_some_and(|kms| {
        let _code = kms.layer.code();
        (kms.selftest)();
        true
    })
}
