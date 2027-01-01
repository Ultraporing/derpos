//! `hello-std dri [sysfs|card|show|hostile|security|budget|hold|mm]`: the DRM device nodes (/dev/dri) with Linux's
//! ABI: render node, dumb buffers, mmap, modesetting and page flips, fences (syncobj, sync_file), dma-buf. The same
//! calls work on Linux (from a text console). Needs a driver: on DerpOS `display linux`.

mod abi;
mod card;
mod hostile;
mod mm;
mod security;

use abi::*;

pub fn run(part: Option<&str>) {
    match part {
        None => render(),
        Some("card") => card::run(),
        Some("sysfs") => sysfs(),
        Some("show") => card::show(),
        Some("hostile") => hostile::run(),
        Some("security") => security::run(),
        Some("budget") => security::budget(),
        Some("hold") => security::hold(),
        Some("mm") => mm::run(),
        Some(other) => println!("dri: no part {other}"),
    }
}

/// What any program of the session may do: the render node.
fn render() {
    let Some(fd) = open(RENDER, O_RDWR | O_CLOEXEC) else {
        println!("dri: no render node, error {}", errno());
        return;
    };
    let (mode, rdev) = stat(fd);
    println!("dri: render node is character device {} {}:{}", mode & 0o170000 == 0o020000, rdev >> 8, rdev & 0xFF);
    println!("dri: driver {}", version(fd).unwrap_or_default());
    // no modesetting on a render node
    let mut crtc = [0u64; 13];
    let refused = ioctl(fd, SETCRTC, crtc.as_mut_ptr());
    println!("dri: render node refuses modesetting {}", refused == -1 && errno() == EACCES);
    fences(fd);
    let listed = std::fs::read_dir("/dev/dri").map(|d| d.count()).unwrap_or(0);
    println!("dri: /dev/dri has {listed} nodes");
    close(fd);
}

/// A signalled syncobj as a sync_file: poll, merge, file info.
fn fences(fd: i32) {
    let mut object = [0u32, SYNCOBJ_SIGNALED];
    if ioctl(fd, SYNCOBJ_CREATE, object.as_mut_ptr()) != 0 {
        println!("dri: no syncobj, error {}", errno());
        return;
    }
    let mut export = SyncobjHandle { handle: object[0], flags: 1, fd: -1, ..Default::default() };
    if ioctl(fd, SYNCOBJ_HANDLE_TO_FD, &mut export) != 0 {
        println!("dri: no sync_file, error {}", errno());
        return;
    }
    let sync = export.fd;
    let ready = poll_in(sync, 1000);
    let mut merge = SyncMerge { fd2: sync, ..Default::default() };
    let merged = ioctl(sync, SYNC_MERGE, &mut merge);
    let mut info = SyncInfo::default();
    let told = ioctl(merge.fence, SYNC_FILE_INFO, &mut info);
    println!(
        "dri: fence ready {ready}, merged {} status {}",
        merged == 0 && poll_in(merge.fence, 1000),
        if told == 0 { info.status } else { -errno() }
    );
    let mut wait = SyncobjWait { handles: object.as_ptr() as u64, timeout: i64::MAX, count: 1, ..Default::default() };
    println!("dri: syncobj wait {}", ioctl(fd, SYNCOBJ_WAIT, &mut wait));
    close(merge.fence);
    close(sync);
    ioctl(fd, SYNCOBJ_DESTROY, object.as_mut_ptr());
}

/// The render node found the way libdrm (and so Mesa) finds it: `/sys/dev/char`, the links to its PCI function, and the files there.
fn sysfs() {
    let base = "/sys/dev/char/226:128";
    let text = |path: String| std::fs::read_to_string(path).unwrap_or_default();
    let real = |path: String| std::fs::canonicalize(path).map(|p| p.display().to_string()).unwrap_or_default();
    let subsystem = |path: String| {
        std::fs::read_link(path).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
    };
    let drm = std::fs::metadata(format!("{base}/device/drm")).is_ok_and(|m| m.is_dir());
    let name = text(format!("{base}/uevent")).contains("DEVNAME=dri/renderD128");
    println!("dri: sysfs node {drm} {name}");
    println!("dri: sysfs bus {}", subsystem(format!("{base}/device/subsystem")).unwrap_or_default());
    // ".." leaves what the link leads to (the PCI function), not the node's folder
    let back = subsystem(format!("{base}/device/drm/renderD128/subsystem"));
    println!("dri: sysfs class {}", back.unwrap_or_default());
    // ".." leaves the folder the link leads to: lexically there is no /sys/dev/char/card0
    let beside = text(format!("{base}/../card0/dev"));
    println!("dri: sysfs dot-dot {}", beside.trim());
    let before = std::env::current_dir().unwrap_or_default();
    let entered = std::env::set_current_dir("/sys/class/drm/card0").is_ok();
    let here = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
    let relative = text(String::from("../renderD128/dev"));
    let _ = std::env::set_current_dir(before);
    println!("dri: sysfs chdir {entered} {} {}", here.ends_with("/drm/card0"), relative.trim());
    let function = real(format!("{base}/device"));
    let slot = function.rsplit('/').next().unwrap_or("");
    println!(
        "dri: sysfs PCI {} {} {}",
        text(format!("{function}/vendor")).trim(),
        text(format!("{function}/device")).trim(),
        !slot.is_empty() && text(format!("{function}/uevent")).contains(&format!("PCI_SLOT_NAME={slot}"))
    );
}

fn version(fd: i32) -> Option<String> {
    let mut version = Version::default();
    if ioctl(fd, VERSION, &mut version) != 0 {
        return None;
    }
    let mut name = vec![0u8; version.name_len];
    let mut date = vec![0u8; version.date_len];
    let mut desc = vec![0u8; version.desc_len];
    (version.name, version.date, version.desc) = (name.as_mut_ptr(), date.as_mut_ptr(), desc.as_mut_ptr());
    (ioctl(fd, VERSION, &mut version) == 0).then(|| String::from_utf8_lossy(&name).into_owned())
}
