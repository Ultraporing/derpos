//! The process side of the write limit (`files/winscope.rs`): which program asks, and what the user is told when a
//! write of a Windows program is refused.

use super::*;
use alloc::format;

impl Process {
    /// The program's file as the file server finds it, whatever the current folder is by then.
    pub(in crate::process) fn own_program(&mut self) -> String {
        if let Some(identity) = &self.winx.identity {
            return identity.clone();
        }
        let program = self.winx.program.clone();
        if program.starts_with('/') {
            return program;
        }
        let install = self.installation();
        let path = format!("{}/{program}", install.folder().trim_end_matches('/'));
        crate::files::route::volume_path(install.volume(), &path)
    }

    /// Says once per program why a change was refused: most programs report no more than that saving failed.
    pub(in crate::process) fn write_refused(&mut self, path: &str, error: &str) {
        let why = match error {
            crate::files::winscope::REFUSED_SCOPE => {
                "a Windows program writes only in its folder, the user profile and temp"
            }
            "read-only filesystem" => {
                "the volume is mounted read-only (mount -w; a dirty or hibernated NTFS volume stays read-only)"
            }
            _ => return,
        };
        if !core::mem::replace(&mut self.winx.write_warned, true) {
            let text = format!("\nprogram: cannot write {path}: {why}\n");
            console::print_for(self.output_terminal, &text);
        }
    }
}
