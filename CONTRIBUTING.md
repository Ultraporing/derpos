# Branches and merging

- `master` (the main branch): stable milestones only. `development` is merged into it
  when a milestone is stable and the owner agrees.
- `development`: integration branch; every other branch starts here. It always builds and passes the tests.
- `feature/<name>`, `fix/<name>`, `docs/<name>`: one topic each, branched from `development`.

Workflow:
1. `git switch -c feature/<name> development`
2. Small commits that build; only files that belong to the topic.
3. Test: `kernel\build.bat`, then `cargo run --release --manifest-path tools/derptool/Cargo.toml -- regress - - [image]` (build-rs of this checkout, work dir `.regress/<branch>`, free ports: runs of different
   branches or worktrees do not disturb each other)
   plus the feature's own tests.
4. `git push -u origin feature/<name>` (GitHub Actions does not run for topic branches: the local
   `derptool regress` run in step 3 is the test, so it must pass before anyone pushes, agents included)
5. Open a pull request against `development` (`gh pr create --base development`) and merge it with a merge commit
   (`gh pr merge --merge --delete-branch`). `development` and `master` are protected: they take changes only through
   pull requests, and no force push or deletion, for owners and agents alike. The CI runs on
   `development` and `master` only, so a merge is the one moment the runners start.
6. Delete the merged branch locally, too.

Published history is never rewritten (no force push).

Files stay inside the project folder: scratch files, logs, test images and work directories go to `.scratch/` and
`.regress/` (both in `.gitignore`), never to the user's profile, `C:` or a system temp directory. `derptool regress`
points TEMP there itself.

Parallel work (people or agents): each works in a separate copy or `git worktree`.
Shared files (`main.rs`, `files.rs`, `shell.rs`, `ROADMAP.md`) are wired up at merge time.

- README.md, ROADMAP.md and docs/ are updated on every feature branch, before it is merged.
- Line endings are LF in every text file, as git stores them (`.gitattributes`); only Windows `.bat` files are CRLF. Tools that write files must keep LF.
- A new or changed GUI window gets new screenshots in `docs/screenshots/` in the same branch (`derptool drive ... shot:<name>`), and the old ones that show the changed part are retaken, so the pictures in the README and the wiki are never out of date.

# Code style

People have to maintain and read this code, so it follows ordinary clean-code rules:

- **Formatting:** `rustfmt` with the `rustfmt.toml` in the repository root (edition 2024, 120 columns). Run
  `derptool fmt` (formats everything, `derptool fmt <files>` only those); `derptool fmt --check` only looks. Run
  `derptool fmt --install-hook` once per clone: the pre-commit hook then formats the staged Rust files on every commit
  and stages them again (it refuses a file that also has unstaged changes, and does nothing until derptool is built).
  CI runs `derptool fmt --check`, so unformatted code does not get through.
  rustfmt comes from `rustup component add rustfmt` (or the environment variable RUSTFMT). A pure formatting change gets
  its own commit so that diffs stay readable.
- **Small files:** a file has one job. Aim for under 500 lines; above 800 lines a file is split before more is added
  (move code into a module directory with `mod.rs` or a sibling file per topic; a pure move changes no behaviour and is
  its own commit). No file of thousands of lines.
- **Small functions:** a function does one thing and fits on a screen; long `match` arms call named functions.
- **Names say what things are**; comments say why (the reason, the on-disk format, the threat), not what the next line does.
- **No dead code, no commented-out code, no unused imports or warnings** left in a commit.
- **Tools are Rust only** (std, no external crates): `tools/derptool`. No new Python, JavaScript or shell scripts for tooling.
- **Tests with the code:** a new driver or algorithm comes with a self test or a regress check, and a hardware-accelerated
  version with a check against its software twin (see `docs/performance-research.md`).

# Where files go

The root stays small: a new top-level entry needs a reason, a line here and in `tools/derptool/src/layout.rs`
(`derptool layout` runs in CI and in the pre-commit hook and fails otherwise).

| Folder | What belongs there |
| --- | --- |
| `kernel/` | the kernel, its build script, the Linux driver layer (`lx/`) and the stick files |
| `userland/linux/` | Linux test programs (`demo`, `std`) |
| `userland/derpos/` | the SDK of native DerpOS programs: `libderp` and the `template` test program (docs/sdk.md) |
| `userland/libc32/` | the 32-bit C library test program (built by `derptool regress`: target `i686-unknown-linux-musl`, or `DERP_I686_SYSROOT`) |
| `userland/windows/` | Windows test programs and DerpOS's own DLLs |
| `userland/wayland/` | build of the Wayland test programs (`derptool wayland`, in the Linux VM) |
| `userland/doom/` | the Doom port |
| `examples/` | example DerpScript files |
| `tools/` | host tools: `derptool`, `fshost` (the file system drivers built for the host: power cuts, damaged volumes), `run/` (the `run*.bat` start scripts), fixtures |
| `docs/` | documentation and screenshots |
| `fuzz/` | fuzz targets |
| `.scratch/`, `build-rs/` | not in git: temporary files and build output; clean `.scratch/` after tests |

# Test tools (derptool)

All host tooling is one Rust program, `tools/derptool` (std only). Build it once with
`cargo build --release --manifest-path tools/derptool/Cargo.toml`; the CI jobs call
`tools/derptool/target/release/derptool` the same way. Besides `regress`, `drive`, `mkdisk` and `ntfs-check` it has
`mbrwrap <fs.img> <disk.img>` (filesystem image to MBR disk image), `fixture <name> <dir>` and `verify <name> <dir>`
(the test files the CI writes into mounted images, e.g. `fixture xfs-read mnt`, `verify xfs-verify mnt`) and
`serve <dir> <port>` (small HTTP server for the `http` command tests).

## Where to write what

- **Discussions**: questions, open ideas, what runs on your hardware (Q&A, Ideas, Show and tell, Polls).
- **Issues**: bugs that can be reproduced and concrete work. A discussion that turns into agreed work becomes an issue.
- **Security problems**: privately through the Security tab ("Report a vulnerability"), never in public.
- Do not post game data or other copyrighted files anywhere in the repository or the discussions.
