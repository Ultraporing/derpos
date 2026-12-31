//! Builds `userland/windows/controls`, the program of the common controls, scroll bars and focus messages, for 64 and
//! 32 bit, as `dstest.rs` builds its program.

use std::path::{Path, PathBuf};

/// Writes `controls64.exe` and `controls32.exe` to `work` and returns them.
pub fn build(root: &Path, work: &Path) -> Result<[PathBuf; 2], String> {
    crate::dstest::build_alone(root, work, "controls", "start")
}
