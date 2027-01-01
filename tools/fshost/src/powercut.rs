//! Power cuts: the writes of every change are recorded, and the disk is rebuilt as it can look if the power goes at
//! any of them. Between two flushes the writes may arrive in any order, in part, and the last one torn.
//!
//! The rule: a volume the driver still writes to shows the state before or after the change that was under way, never
//! anything else. btrfs (copy on write) must take every cut. XFS and HFS+ may refuse one in the middle of a change,
//! for the one reason their design has (a log to replay, not unmounted cleanly) and not more often than `Rules` says;
//! the file system's own tools then repair it (the images written with `--keep` are for them). A change ends with a
//! flush, so nothing of it is still under way when the next one starts.

use crate::disk::{Disk, Event};
use crate::ops::Op;
use crate::part::Volume;
use crate::walk::{self, Mount, Tree};
use crate::watch::{Step, Watch};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// When a driver may refuse to write to a cut volume.
struct Rules {
    reason: &'static str,
    percent: usize,
}

fn rules(fs: &str) -> Rules {
    match fs {
        "xfs" => Rules { reason: "the log holds changes", percent: 95 },
        "hfsplus" => Rules { reason: "was not unmounted cleanly", percent: 90 },
        _ => Rules { reason: "", percent: 0 },
    }
}

pub struct Settings {
    /// The changes to make.
    pub ops: Vec<Op>,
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
pub(crate) struct Cut {
    pub whole: usize,
    pub also: Vec<(usize, usize)>,
    pub what: &'static str,
}

pub(crate) fn cuts(events: &[Event]) -> Vec<Cut> {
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
    out.push(Cut { whole: events.len(), also: Vec::new(), what: "complete" });
    out
}

/// The cuts to try: of every kind between every two flushes about the same number, the first and the last of each
/// among them.
pub(crate) fn sample(all: &[Cut], per_change: usize) -> Vec<usize> {
    let mut kinds: BTreeMap<(usize, &str), Vec<usize>> = BTreeMap::new();
    for (n, cut) in all.iter().enumerate() {
        kinds.entry((cut.whole, cut.what)).or_default().push(n);
    }
    let each = (per_change / kinds.len().max(1)).max(2);
    let mut out = BTreeSet::new();
    for list in kinds.values() {
        let take = each.min(list.len());
        out.extend((0..take).map(|i| list[i * (list.len() - 1) / (take - 1).max(1)]));
    }
    out.into_iter().collect()
}

pub(crate) fn apply(disk: &mut Disk, event: &Event, sectors: usize) {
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

/// A power cut while a journal is replayed: the next writing mount must end where the whole replay ended, and a
/// read-only mount must refuse the volume or show a whole state, never half of one.
fn replay_cuts(mount: Mount, disk: &Disk, events: &[Event], done: &Tree, whole: [&Tree; 2]) -> Option<String> {
    let all = cuts(events);
    for n in sample(&all, 12) {
        let cut = &all[n];
        let mut state = disk.clone();
        let sectors = |i: usize| match &events[i] {
            Event::Write { data, .. } => data.len() / 512,
            Event::Flush => 0,
        };
        for i in 0..cut.whole {
            apply(&mut state, &events[i], sectors(i));
        }
        for &(i, sectors) in &cut.also {
            apply(&mut state, &events[i], sectors);
        }
        if let Ok(read) = walk::read(mount, &state)
            && !whole.contains(&&read)
        {
            return Some(format!("replay cut {n} ({}): a read-only mount shows a mix", cut.what));
        }
        let volume = Volume::new(state);
        if let Err(e) = mount(&volume, true) {
            return Some(format!("replay cut {n} ({}): refused: {e}", cut.what));
        }
        if walk::read(mount, &volume.disk.lock().unwrap()).ok().as_ref() != Some(done) {
            return Some(format!("replay cut {n} ({}): another state after the next replay", cut.what));
        }
    }
    None
}

pub fn run(fs_name: &str, mount: Mount, image: &[u8], settings: &Settings) -> Result<Report, String> {
    let rules = rules(fs_name);
    let mut report = Report::default();
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut base = Disk::new(image);
    let volume = Volume::new(base.clone());
    let watch = Watch::new(Step::Call, 0);
    let mut fs = mount(&volume, true).map_err(str::to_string)?.ok_or("not recognized")?;
    // a writing mount may set a journal up before the first change
    base = volume.disk.lock().unwrap().clone();
    volume.disk.lock().unwrap().log = Some(log.clone());
    let mut old = walk::read(mount, &base)?;
    drop(watch);
    if walk::has_errors(&old) {
        report.failures.push("the volume has errors before the first change".into());
    }
    // the tools get a list of what each kept image must hold
    let mut expected = String::new();
    for (name, change) in &settings.ops {
        let watch = Watch::new(Step::Change, report.changes as u64);
        let result = change(&mut *fs);
        if let Err(e) = result {
            report.failures.push(format!("{name}: refused without a cut: {e}"));
        }
        report.changes += 1;
        let events = std::mem::take(&mut *log.lock().unwrap());
        let new = walk::read(mount, &volume.disk.lock().unwrap())?;
        drop(watch);
        if walk::has_errors(&new) {
            report.failures.push(format!("{name}: the volume has errors afterwards"));
        }
        if events.last().is_some_and(|e| !matches!(e, Event::Flush)) {
            report.failures.push(format!("{name}: does not end with a flush"));
        }
        let all = cuts(&events);
        let total = all.len();
        let mut disk = base.clone();
        let mut applied = 0;
        for n in sample(&all, settings.per_change) {
            let cut = &all[n];
            while applied < cut.whole {
                let sectors = match &events[applied] {
                    Event::Write { data, .. } => data.len() / 512,
                    Event::Flush => 0,
                };
                apply(&mut disk, &events[applied], sectors);
                applied += 1;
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
            let watch = Watch::new(Step::Cut, report.cuts as u64);
            let written = state.writes;
            let before_mount = state.clone();
            let mounted = Volume::new(state);
            let replay = Arc::new(Mutex::new(Vec::new()));
            mounted.disk.lock().unwrap().log = Some(replay.clone());
            let writable = mount(&mounted, true).map(|found| found.is_some());
            // a writing mount replays a journal: look at what it leaves
            let tree = walk::read(mount, &mounted.disk.lock().unwrap());
            let replay = std::mem::take(&mut *replay.lock().unwrap());
            if let (false, Ok(done)) = (replay.is_empty(), &tree)
                && let Some(wrong) = replay_cuts(mount, &before_mount, &replay, done, [&old, &new])
            {
                report.failures.push(format!("{name}, cut {n}/{total}, then {wrong}"));
            }
            // a replayed journal is for the file system's tools too: what the replay left
            if let Some((folder, every)) = &settings.keep
                && report.cuts % every == 0
                && mounted.disk.lock().unwrap().writes > written
            {
                let file = format!("cut-{:05}.replayed", report.cuts);
                let image = mounted.disk.lock().unwrap().image();
                std::fs::write(folder.join(file), image).map_err(|e| e.to_string())?;
            }
            drop(watch);
            // before the first write and after the last, nothing is under way: the volume must be taken
            let complete = cut.what == "complete";
            let resting = complete || (cut.whole == 0 && cut.also.is_empty());
            let wrong = match (writable, tree) {
                (Ok(true), Ok(tree)) if tree == new || (tree == old && !complete) => None,
                (Ok(true), Ok(tree)) => Some(differences(&tree, if complete { &new } else { &old }, &new)),
                (Ok(true), Err(e)) => Some(e.to_string()),
                (Ok(false), _) => Some("not recognized any more".into()),
                (Err(e), _) if resting || rules.reason.is_empty() || !e.contains(rules.reason) => {
                    Some(format!("refused: {e}"))
                }
                (Err(_), _) => {
                    report.refused += 1;
                    None
                }
            };
            if let Some(wrong) = wrong {
                report.failures.push(format!("{name}, cut {n}/{total} ({}): {wrong}", cut.what));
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
    if report.refused * 100 > report.cuts * rules.percent {
        report.failures.push(format!(
            "{} of {} cuts refused to be written, more than {} percent",
            report.refused, report.cuts, rules.percent
        ));
    }
    if let Some((folder, _)) = &settings.keep {
        std::fs::write(folder.join("cuts.txt"), expected).map_err(|e| e.to_string())?;
        std::fs::write(folder.join("final.img"), base.image()).map_err(|e| e.to_string())?;
    }
    Ok(report)
}
