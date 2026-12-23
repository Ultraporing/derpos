//! `derptool layout`: fails when the repository has a top-level entry that is not listed here. The folders and what
//! belongs in them are described in CONTRIBUTING.md ("Where files go"); change both together.

use std::collections::BTreeSet;
use std::process::Command;

const ALLOWED: [&str; 23] = [
    ".claude",
    ".editorconfig",
    ".gitattributes",
    ".github",
    ".gitignore",
    ".pre-commit-config.yaml",
    ".vscode",
    "CHANGELOG.md",
    "CONTRIBUTING.md",
    "LICENSE",
    "NOTICE",
    "README.md",
    "ROADMAP.md",
    "SECURITY.md",
    "build.bat",
    "docs",
    "examples",
    "fuzz",
    "kernel",
    "rustfmt.toml",
    "tools",
    "userland",
    // build output (ignored by git, listed in case the ignore file is edited)
    "build-rs",
];

/// The top-level names among `files` (paths as git prints them) that are not allowed.
fn strangers<'a>(files: impl Iterator<Item = &'a str>) -> BTreeSet<&'a str> {
    let tops = files.filter(|f| !f.is_empty()).map(|f| f.split('/').next().unwrap_or(f));
    tops.filter(|top| !ALLOWED.contains(top)).collect()
}

pub fn run(_args: &[String]) -> i32 {
    let root = crate::fmt::repo_root();
    // tracked files and new ones that are not ignored
    let listed = Command::new("git").args(["ls-files", "-z", "-co", "--exclude-standard"]).current_dir(&root).output();
    let Some(listed) = listed.ok().filter(|o| o.status.success()) else {
        eprintln!("layout: git ls-files failed in {}", root.display());
        return 1;
    };
    let listed = String::from_utf8_lossy(&listed.stdout);
    let found = strangers(listed.split('\0'));
    for name in &found {
        eprintln!("layout: unexpected top-level entry '{name}' (see CONTRIBUTING.md, \"Where files go\")");
    }
    i32::from(!found.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_listed_top_level_entries_pass() {
        let files = ["kernel/src/main.rs", "README.md", "notes.txt", "user-new/src/lib.rs", ""];
        let found: Vec<_> = super::strangers(files.into_iter()).into_iter().collect();
        assert_eq!(found, ["notes.txt", "user-new"]);
    }
}
