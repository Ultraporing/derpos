//! The virtual part of `/sys`: processors and power (syspower.rs), and what libdrm and Mesa read to find a graphics
//! device, while Linux's DRM driver runs the display (docs/linux-drivers.md): the virtio-gpu as a PCI function with its
//! two DRM nodes and its virtio device, laid out as Linux does it, with the symbolic links. Everything else of `/sys`
//! is what the volume holds.

use super::*;
use alloc::format;

const PCI_BUS: &str = "/sys/bus/pci";
const VIRTIO_BUS: &str = "/sys/bus/virtio";
const DRM_CLASS: &str = "/sys/class/drm";
/// The DRM nodes: name and minor number (dri.rs).
const NODES: [(&str, u32); 2] = [("card0", 0), ("renderD128", 128)];
/// Links followed in one path, as Linux's limit.
const LINKS: usize = 40;

pub(super) enum Node {
    Folder(Vec<(String, u8, u64)>),
    File(Vec<u8>),
    Link(String),
}

/// What the tree is made of.
struct Device {
    function: crate::pci::Function,
    /// `/sys/devices/pci0000:00/0000:bb:dd.f`
    path: String,
    address: String,
}

/// The virtio-gpu of the machine (vendor 1af4, device 1050), if Linux's driver has it.
fn device() -> Option<Device> {
    if !crate::display::linux::active() {
        return None;
    }
    // the bus is searched once: a walk asks for every part of a path
    static FOUND: Lock<Option<crate::pci::Function>> = Lock::new(None);
    let mut found = *FOUND.lock();
    if found.is_none() {
        crate::pci::for_each(|f| {
            if found.is_none() && f.read(0) == 0x1050_1AF4 {
                found = Some(f);
            }
        });
        *FOUND.lock() = found;
    }
    let function = found?;
    let (bus, slot, number) = function.location();
    let address = format!("0000:{bus:02x}:{slot:02x}.{number}");
    Some(Device { function, path: format!("/sys/devices/pci0000:{bus:02x}/{address}"), address })
}

fn file(text: String) -> Node {
    Node::File(text.into_bytes())
}

fn folder(names: &[(&str, u8)]) -> Node {
    Node::Folder(names.iter().map(|(n, kind)| (String::from(*n), *kind, 0)).collect())
}

impl Device {
    /// The node at `path`, which has no links, "." or ".." left in it.
    fn node(&self, path: &str) -> Option<Node> {
        let (id, subsystem) = (self.function.read(0), self.function.read(0x2C));
        let revision = self.function.read(8) & 0xFF;
        let virtio = format!("{}/virtio0", self.path);
        if path == "/sys" {
            return Some(folder(&[("bus", b'd'), ("class", b'd'), ("dev", b'd'), ("devices", b'd')]));
        }
        match path {
            "/sys/bus" => return Some(folder(&[("pci", b'd'), ("virtio", b'd')])),
            PCI_BUS | VIRTIO_BUS => return Some(folder(&[])),
            "/sys/class" => return Some(folder(&[("drm", b'd')])),
            "/sys/dev" => return Some(folder(&[("char", b'd')])),
            _ => {}
        }
        if path == "/sys/devices" {
            let root = self.path.rsplit_once('/')?.0.rsplit_once('/')?.1;
            return Some(folder(&[(root, b'd')]));
        }
        if self.path.rsplit_once('/')?.0 == path {
            return Some(folder(&[(&self.address, b'd')]));
        }
        if path == DRM_CLASS {
            return Some(folder(&NODES.map(|n| (n.0, b'l'))));
        }
        if path == "/sys/dev/char" {
            let names = NODES.map(|n| format!("226:{}", n.1));
            return Some(folder(&[(&names[0], b'l'), (&names[1], b'l')]));
        }
        // the nodes lie under the PCI function, not under its virtio device, as Linux has it for virtio-gpu
        for (name, minor) in NODES {
            let node = format!("{}/drm/{name}", self.path);
            if path.strip_prefix("/sys/dev/char/226:").is_some_and(|m| m.parse() == Ok(minor))
                || path.strip_prefix(DRM_CLASS).and_then(|p| p.strip_prefix('/')) == Some(name)
            {
                return Some(Node::Link(node));
            }
            let Some(rest) = path.strip_prefix(&node) else { continue };
            return Some(match rest {
                "" => folder(&[("dev", b'f'), ("device", b'l'), ("subsystem", b'l'), ("uevent", b'f')]),
                "/dev" => file(format!("226:{minor}\n")),
                "/device" => Node::Link(self.path.clone()),
                "/subsystem" => Node::Link(String::from(DRM_CLASS)),
                "/uevent" => file(format!("MAJOR=226\nMINOR={minor}\nDEVNAME=dri/{name}\nDEVTYPE=drm_minor\n")),
                _ => return None,
            });
        }
        if let Some(rest) = path.strip_prefix(&virtio) {
            return Some(match rest {
                "" => folder(&[("subsystem", b'l'), ("uevent", b'f')]),
                "/subsystem" => Node::Link(String::from(VIRTIO_BUS)),
                "/uevent" => file(String::from("DRIVER=virtio_gpu\nMODALIAS=virtio:d00000010v00001AF4\n")),
                _ => return None,
            });
        }
        if path.strip_prefix(&self.path) == Some("/drm") {
            return Some(folder(&NODES.map(|n| (n.0, b'd'))));
        }
        Some(match path.strip_prefix(&self.path)? {
            "" => folder(&[
                ("class", b'f'),
                ("config", b'f'),
                ("device", b'f'),
                ("drm", b'd'),
                ("revision", b'f'),
                ("subsystem", b'l'),
                ("subsystem_device", b'f'),
                ("subsystem_vendor", b'f'),
                ("uevent", b'f'),
                ("vendor", b'f'),
                ("virtio0", b'd'),
            ]),
            "/vendor" => file(format!("0x{:04x}\n", id & 0xFFFF)),
            "/device" => file(format!("0x{:04x}\n", id >> 16)),
            "/subsystem_vendor" => file(format!("0x{:04x}\n", subsystem & 0xFFFF)),
            "/subsystem_device" => file(format!("0x{:04x}\n", subsystem >> 16)),
            "/revision" => file(format!("0x{revision:02x}\n")),
            "/class" => file(format!("0x{:06x}\n", self.function.class())),
            // the standard header only, which is all a program that is not root may read on Linux
            "/config" => Node::File((0..16).flat_map(|i| self.function.read(i * 4).to_le_bytes()).collect()),
            "/subsystem" => Node::Link(String::from(PCI_BUS)),
            "/uevent" => file(format!(
                "DRIVER=virtio-pci\nPCI_CLASS={:X}\nPCI_ID={:04X}:{:04X}\nPCI_SUBSYS_ID={:04X}:{:04X}\n\
                 PCI_SLOT_NAME={}\n",
                self.function.class(),
                id & 0xFFFF,
                id >> 16,
                subsystem & 0xFFFF,
                subsystem >> 16,
                self.address
            )),
            _ => return None,
        })
    }
}

/// The node at `path` in either tree; a folder that both have holds the entries of both.
fn node(graphics: Option<&Device>, path: &str) -> Option<Node> {
    match (syspower::node(path), graphics.and_then(|d| d.node(path))) {
        (Some(Node::Folder(mut entries)), Some(Node::Folder(others))) => {
            for other in others {
                if !entries.iter().any(|e| e.0 == other.0) {
                    entries.push(other);
                }
            }
            Some(Node::Folder(entries))
        }
        (power, graphics) => power.or(graphics),
    }
}

/// The node `path` names, with the links on the way followed (the last one only if `follow`). None: not part of this
/// tree. ".." steps out of what the link before it leads to, as Linux walks a path.
pub(super) fn lookup(path: &str, follow: bool) -> Option<Node> {
    resolve(path, follow).map(|found| found.1)
}

/// `lookup`, and the path without links, "." or ".." under which the node lies (what `getcwd` tells).
pub(super) fn resolve(path: &str, follow: bool) -> Option<(String, Node)> {
    if path != "/sys" && !path.starts_with("/sys/") {
        return None;
    }
    let graphics = device();
    let mut done = String::new();
    let mut rest: Vec<String> = path.split('/').rev().map(String::from).collect();
    let mut links = 0;
    while let Some(part) = rest.pop() {
        match part.as_str() {
            "" | "." => continue,
            ".." => {
                done.truncate(done.rfind('/').unwrap_or(0));
                continue;
            }
            _ => {}
        }
        let next = format!("{done}/{part}");
        match node(graphics.as_ref(), &next)? {
            Node::Link(target) if follow || rest.iter().any(|p| !p.is_empty()) => {
                links += 1;
                if links > LINKS {
                    return None;
                }
                done.clear();
                rest.extend(target.split('/').rev().map(String::from));
            }
            _ => done = next,
        }
    }
    if done.is_empty() {
        return None;
    }
    let found = node(graphics.as_ref(), &done)?;
    Some((done, found))
}
