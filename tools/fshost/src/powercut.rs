//! Power cuts: the writes of every change are recorded, and the disk is rebuilt as it can look if the power goes at
//! any of them. Between two flushes the writes may arrive in any order, in part, and the last one torn.
//!
//! The rule: a volume the driver still writes to (or reads, for btrfs and APFS) shows the state before or after the
//! change that was under way, never anything else. Refusing to mount is allowed; the file system's own tools must
//! then repair it (the images written with `--keep` are for them).

use crate::disk::{Disk, Event};
use crate::ops::script;
use crate::part::Volume;
use crate::walk::{self, Mount, Tree};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub struct Settings {
    pub many: usize,
    /// Of the cut points of one change, only about this many are tried.
    pub per_change: usize,
    /// Where to write sample images for the file system's tools, and every how many.
    pub keep: Option<(PathBuf, usize)>,
}

#[derive(Default)]
pub struct Report {
    pub changes: usize,
    pub cuts: usize,
    pub refused: usize,
    pub kept: usize,
    pub failures: Vec<String>,
}

/// One state the disk can be left in: the first `whole` events, then some of the writes after them.
struct Cut {
    whole: usize,
    also: Vec<(usize, usize)>,
    what: &'static str,
}

fn cuts(events: &[Event]) -> Vec<Cut> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < events.len() {
        let end = events[start..].iter().position(|e| matches!(e, Event::Flush)).map_or(events.len(), |n| start + n);
        let count = end - start;
        let size = |i: usize| match &events[start + i] {
            Event::Write { data, .. } => data.len() / 512,
            Event::Flush => 0,
        };
        let whole = |i: usize| (start + i, size(i));
        for k in 0..count {
            let first: Vec<_> = (0..k).map(whole).collect();
            out.push(Cut { whole: start, also: first.clone(), what: "in order" });
            if size(k) > 1 {
                let mut torn = first.clone();
                torn.push((start + k, size(k) / 2));
                out.push(Cut { whole: start, also: torn, what: "torn" });
            }
            // the write `k` arrives alone, or is the only one that does not
            if count > 1 {
                out.push(Cut { whole: start, also: vec![whole(k)], what: "one alone" });
                let others = (0..count).filter(|&i| i != k).map(whole).collect();
                out.push(Cut { whole: start, also: others, what: "one lost" });
            }
        }
        start = end + 1;
    }
    out
}

fn apply(disk: &mut Disk, event: &Event, sectors: usize) {
    if let Event::Write { lba, data } = event {
        disk.patch(*lba, &data[..sectors * 512]);
    }
}

fn differences(tree: &Tree, old: &Tree, new: &Tree) -> String {
    let mut out: Vec<String> = Vec::new();
    for path in tree.keys().chain(old.keys()).chain(new.keys()) {
        let (now, a, b) = (tree.get(path), old.get(path), new.get(path));
        if now != a && now != b {
            out.push(format!("{path}: {now:?}, before {a:?}, after {b:?}"));
        }
    }
    out.sort();
    out.dedup();
    out.truncate(4);
    if out.is_empty() {
        out.push("a mix of the old and the new state".into());
    }
    out.join("; ")
}

pub fn run(mount: Mount, image: &[u8], settings: &Settings) -> Result<Report, String> {
    let mut report = Report::default();
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut base = Disk::new(image);
    let volume = Volume::new(base.clone());
    let mut fs = mount(&volume, true).map_err(str::to_string)?.ok_or("not recognized")?;
    volume.disk.lock().unwrap().log = Some(log.clone());
    let mut old = walk::read(mount, &base)?;
    // the tools get a list of what each kept image must hold
    let mut expected = String::new();
    for (name, change) in script(settings.many) {
        let result = change(&mut *fs);
        if let Err(e) = result {
            report.failures.push(format!("{name}: refused without a cut: {e}"));
        }
        report.changes += 1;
        let events = std::mem::take(&mut *log.lock().unwrap());
        let new = walk::read(mount, &volume.disk.lock().unwrap())?;
        let all = cuts(&events);
        // evenly spread, plus the last ones: the end of a commit is where the order matters most
        let step = (all.len() / settings.per_change.max(1)).max(1);
        let total = all.len();
        let mut disk = base.clone();
        let mut applied = 0;
        for (n, cut) in all.iter().enumerate() {
            while applied < cut.whole {
                let sectors = match &events[applied] {
                    Event::Write { data, .. } => data.len() / 512,
                    Event::Flush => 0,
                };
                apply(&mut disk, &events[applied], sectors);
                applied += 1;
            }
            if n % step != 0 && n + 6 < total {
                continue;
            }
            report.cuts += 1;
            let mut state = disk.clone();
            for &(i, sectors) in &cut.also {
                apply(&mut state, &events[i], sectors);
            }
            if let Some((folder, every)) = &settings.keep
                && report.cuts % every == 0
            {
                let file = format!("cut-{:05}.img", report.cuts);
                std::fs::write(folder.join(&file), state.image()).map_err(|e| e.to_string())?;
                // the states before and after, for `fshost compare` once the tools have repaired or replayed it
                let states = format!("{}\n{}", walk::text(&old), walk::text(&new));
                std::fs::write(folder.join(format!("{file}.states")), states).map_err(|e| e.to_string())?;
                expected.push_str(&format!("{file} {name} ({}, event {n} of {total})\n", cut.what));
                report.kept += 1;
            }
            // what may still be written must be sound
            let writable = mount(&Volume::new(state.clone()), true).is_ok();
            let tree = walk::read(mount, &state);
            match (writable, tree) {
                (_, Ok(tree)) if tree == old || tree == new => {}
                (false, _) => report.refused += 1,
                (true, Ok(tree)) => report.failures.push(format!(
                    "{name}, cut {n}/{total} ({}): {}",
                    cut.what,
                    differences(&tree, &old, &new)
                )),
                (true, Err(e)) => report.failures.push(format!("{name}, cut {n}/{total} ({}): {e}", cut.what)),
            }
            if report.failures.len() >= 20 {
                return Ok(report);
            }
        }
        while applied < events.len() {
            if let Event::Write { data, .. } = &events[applied] {
                apply(&mut disk, &events[applied], data.len() / 512);
            }
            applied += 1;
        }
        base = disk;
        old = new;
    }
    if let Some((folder, _)) = &settings.keep {
        std::fs::write(folder.join("cuts.txt"), expected).map_err(|e| e.to_string())?;
        std::fs::write(folder.join("final.img"), base.image()).map_err(|e| e.to_string())?;
    }
    Ok(report)
}
