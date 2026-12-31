//! Files that `execve` has to refuse: the calling program goes on.

use super::*;

/// The start of an ELF header: `class` 1 is 32 bit, `kind` 2 an executable, `machine` 3 is i386 and 62 x86-64.
fn header(class: u8, kind: u16, machine: u16) -> Vec<u8> {
    let mut file = vec![0u8; 4096];
    file[..7].copy_from_slice(&[0x7F, b'E', b'L', b'F', class, 1, 1]);
    file[16..18].copy_from_slice(&kind.to_le_bytes());
    file[18..20].copy_from_slice(&machine.to_le_bytes());
    file
}

/// An i386 program that names an interpreter which is not there.
fn lost_interpreter() -> Vec<u8> {
    let mut file = header(1, 2, 3);
    let words = |file: &mut Vec<u8>, at: usize, values: &[u32]| {
        for (i, v) in values.iter().enumerate() {
            file[at + 4 * i..at + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
    };
    words(&mut file, 24, &[0x0804_8000, 52]); // entry, program headers
    file[42..46].copy_from_slice(&[32, 0, 2, 0]); // their size and count
    words(&mut file, 52, &[3, 256, 0, 0, 12, 12, 4, 1]); // PT_INTERP
    words(&mut file, 84, &[1, 0, 0x0804_8000, 0x0804_8000, 4096, 4096, 5, 4096]); // PT_LOAD
    file[256..268].copy_from_slice(b"/no/such/ld\0");
    file
}

fn refused(name: &str, file: &[u8]) -> i32 {
    use std::os::unix::fs::PermissionsExt;
    let written = std::fs::write(name, file)
        .and_then(|()| std::fs::set_permissions(name, std::fs::Permissions::from_mode(0o755)));
    if let Err(e) = written {
        // a volume without permissions (FAT) runs every file
        if e.kind() != std::io::ErrorKind::Unsupported && e.kind() != std::io::ErrorKind::PermissionDenied {
            return -1;
        }
    }
    let error = exec(&format!("./{name}"), &[name]);
    let _ = std::fs::remove_file(name);
    error
}

pub fn run() {
    const ENOENT: i32 = 2;
    const ENOEXEC: i32 = 8;
    const EFAULT: i32 = 14;
    say("an x32 program is refused", refused("x32.elf", &header(1, 2, 62)) == ENOEXEC);
    say("a 32 bit object file is refused", refused("rel.elf", &header(1, 1, 3)) == ENOEXEC);
    say("a lost interpreter is told", refused("lost.elf", &lost_interpreter()) == ENOENT);
    let argv = [8usize as *const c_char, std::ptr::null()];
    // SAFETY: the kernel is to refuse the pointer
    let failed = unsafe { execv(c"./xlibc.elf".as_ptr(), argv.as_ptr()) } == -1;
    say("a bad argument pointer is refused", failed && std::io::Error::last_os_error().raw_os_error() == Some(EFAULT));
}
