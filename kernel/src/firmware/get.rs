//! Where the files come from: linux-firmware on git.kernel.org over HTTPS, at the tag of the manifest, or a folder
//! of an installed Linux (`/lib/firmware`, plain or `.zst`). Either way only a file of the manifest's size and
//! SHA-256 is taken, so neither the server nor the disk is trusted. Nothing is sent but the request for the file.

use super::{Item, store};
use crate::files::Files;
use crate::{net, web};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const OFFICIAL: &str = "https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain";

/// The address of the source, as it is shown. The shell variable `FIRMWARE_URL` (`https://[name@]host[:port]/folder`)
/// replaces it, for a mirror or the tests: what arrives must still be what the manifest says.
pub fn source() -> String {
    crate::vars::variable_get("FIRMWARE_URL").unwrap_or_else(|| String::from(OFFICIAL))
}

fn download(item: &Item, release: &str) -> Result<Vec<u8>, String> {
    let base = source();
    let base = base.trim_end_matches('/');
    let mut address = format!("{base}/{}", item.path);
    if base == OFFICIAL {
        address = format!("{address}?h={release}");
    }
    let (url, host) = web::Url::named(&address)?;
    if !url.secure {
        return Err(String::from("only an https:// address is used"));
    }
    let ip = net::parse_ip(&host).map_or_else(|| net::resolve(&host).map_err(String::from), Ok)?;
    // no redirects are followed; the size limit is the manifest's
    let response = web::get_until(&url, ip, item.size, &crate::script::interrupted)?;
    if response.status != 200 {
        return Err(format!("the server answered {}", response.status));
    }
    Ok(response.body)
}

/// `folder/<path>` or `folder/<path>.zst`; a file of the wrong size is not read.
fn local(files: &mut Files, folder: &str, item: &Item) -> Option<Vec<u8>> {
    let at = format!("{}/{}", folder.trim_end_matches('/'), item.path);
    if files.stat(&at).is_ok_and(|e| e.size == item.size as u64) {
        return files.read(&at).ok();
    }
    let packed = format!("{at}.zst");
    files.stat(&packed).ok().filter(|e| e.size <= item.size as u64 + 1024)?;
    crate::crypto::zstd::decompress(&files.read(&packed).ok()?, item.size).ok()
}

/// One file of the manifest, checked: from `folder` if given and it has it, else from the server, unless the group's
/// files are no part of linux-firmware (`online` false).
pub fn fetch(
    files: &mut Files,
    folder: Option<&str>,
    item: &Item,
    release: &str,
    online: bool,
) -> Result<Vec<u8>, String> {
    if let Some(data) = folder.and_then(|f| local(files, f, item)).filter(|d| store::is(item, d)) {
        return Ok(data);
    }
    if !online {
        return Err(format!("{}: not in the folder, or not the file the manifest names", item.path));
    }
    // Ctrl+C also while the connection is being made, which then ends by itself
    let answer = download(item, release);
    if crate::script::interrupted() {
        return Err(String::from("stopped"));
    }
    let data = answer.map_err(|e| format!("{}: {e}", item.path))?;
    if !store::is(item, &data) {
        return Err(format!("{}: not the file the manifest names (size or SHA-256 differ)", item.path));
    }
    Ok(data)
}
