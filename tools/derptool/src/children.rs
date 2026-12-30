//! Builds `userland/windows/children`, the program that starts child processes, for 64 and 32 bit, as `dstest.rs`
//! builds its program.

use std::path::{Path, PathBuf};

/// Writes `children64.exe` and `children32.exe` to `work` and returns them.
pub fn build(root: &Path, work: &Path) -> Result<[PathBuf; 2], String> {
    crate::dstest::build_alone(root, work, "children", "start_program")
}
