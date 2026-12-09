//! `top`: a live text screen with the load of every CPU, memory, uptime, the threads and the programs in the
//! background. `top -n 1` prints one frame and ends (for scripts and tests).

use crate::task::{self, Kind, ThreadInfo};
use crate::{console, cpu, input, mem, print, println, process, script};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Cpu,
    Time,
    State,
}

impl Sort {
    fn next(self) -> Sort {
        match self {
            Sort::Cpu => Sort::Time,
            Sort::Time => Sort::State,
            Sort::State => Sort::Cpu,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Sort::Cpu => "cpu",
            Sort::Time => "time",
            Sort::State => "state",
        }
    }
}

/// What the previous frame saw, to get the load of the last interval.
#[derive(Default)]
struct Snapshot {
    at: u64,
    cpus: Vec<(u64, u64)>,
    /// (thread number, CPU time in ticks)
    threads: Vec<(usize, u64)>,
}

fn bar(percent: u64, width: usize) -> String {
    let filled = (percent as usize * width).div_ceil(100).min(width);
    format!("[{}{}]", "#".repeat(filled), " ".repeat(width - filled))
}

fn clock(ticks: u64) -> String {
    let ms = ticks * 1000 / cpu::TIMER_HZ;
    format!("{}:{:02}.{:02}", ms / 60_000, ms / 1000 % 60, ms / 10 % 100)
}

fn state_order(state: &str) -> u8 {
    match state {
        "running" => 0,
        "ready" => 1,
        "waiting" => 2,
        "sleeping" => 3,
        _ => 4,
    }
}

/// Draws one frame; `lines` is the room on the screen.
fn frame(previous: &Snapshot, sort: Sort, lines: usize, keys: bool) -> Snapshot {
    let now = cpu::ticks();
    let elapsed = now.saturating_sub(previous.at).max(1);
    let cpus = task::cpu_ticks();
    let threads = task::threads();
    let seconds = now / cpu::TIMER_HZ;
    let (free, total) = mem::stats();
    let used = total - free;
    let running = threads.iter().filter(|t| t.state == "running" && t.kind != Kind::Idle).count();
    let mut out = String::new();
    out += &format!(
        "top - up {}:{:02}:{:02}, {} CPUs, {} threads ({} running)\n",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        cpus.len(),
        threads.iter().filter(|t| t.kind != Kind::Idle).count(),
        running
    );
    for (n, &(busy, idle)) in cpus.iter().enumerate() {
        let (before_busy, before_idle) = previous.cpus.get(n).copied().unwrap_or((0, 0));
        let (b, i) = (busy.saturating_sub(before_busy), idle.saturating_sub(before_idle));
        let percent = if b + i == 0 { 0 } else { b * 100 / (b + i) };
        out += &format!("CPU{n:<2} {} {percent:>3}%\n", bar(percent, 30));
    }
    let percent = if total == 0 { 0 } else { used as u64 * 100 / total as u64 };
    out += &format!("Mem   {} {percent:>3}%  {} MiB used, {} MiB free\n", bar(percent, 30), used >> 20, free >> 20);
    out += &format!("sorted by {}{}\n", sort.name(), if keys { "  (s: sort, q: quit)" } else { "" });
    out += "  TID STATE    KIND   LVL  CPU%      TIME  CPU  PROC\n";
    let delta = |t: &ThreadInfo| {
        let before = previous.threads.iter().find(|p| p.0 == t.id).map_or(0, |p| p.1);
        t.ticks.saturating_sub(before)
    };
    let mut list: Vec<(&ThreadInfo, u64)> =
        threads.iter().filter(|t| t.kind != Kind::Idle).map(|t| (t, delta(t))).collect();
    match sort {
        Sort::Cpu => list.sort_by_key(|(t, d)| (core::cmp::Reverse(*d), core::cmp::Reverse(t.ticks), t.id)),
        Sort::Time => list.sort_by_key(|(t, _)| (core::cmp::Reverse(t.ticks), t.id)),
        Sort::State => list.sort_by_key(|(t, _)| (state_order(t.state), t.id)),
    }
    let jobs =
        if crate::session::require(crate::session::Right::Run).is_ok() { process::job_info() } else { Vec::new() };
    let room = lines.saturating_sub(cpus.len() + 6 + if jobs.is_empty() { 0 } else { jobs.len() + 1 }).max(3);
    for (t, d) in list.iter().take(room) {
        let permille = d * 1000 / elapsed;
        let kind = if t.kind == Kind::User { "user" } else { "kernel" };
        let pin = t.pin.map_or(String::from("-"), |p| format!("{p}"));
        let process = t.process.map_or(String::from("-"), |p| format!("{p}"));
        out += &format!(
            "{:>5} {:<8} {:<6} {:>3} {:>3}.{}% {:>9} {:>4} {:>5}\n",
            t.id,
            t.state,
            kind,
            t.level,
            permille / 10,
            permille % 10,
            clock(t.ticks),
            pin,
            process
        );
    }
    if list.len() > room {
        out += &format!("... {} more threads\n", list.len() - room);
    }
    if !jobs.is_empty() {
        out += "Programs:\n";
        for (id, name, exit) in &jobs {
            match exit {
                None => out += &format!("  [{id}] running  {name}\n"),
                Some(code) => out += &format!("  [{id}] done ({code})  {name}\n"),
            }
        }
    }
    print!("{out}");
    Snapshot { at: now, cpus, threads: threads.iter().map(|t| (t.id, t.ticks)).collect() }
}

fn usage() {
    println!("usage: top [-n frames] [-d seconds] [-s cpu|time|state]   (q or Ctrl+C ends, s changes the sorting)");
    script::fail();
}

pub fn top(args: &str) {
    let words = crate::pipe::words(args);
    let (mut frames, mut delay, mut sort) = (0u32, 1u64, Sort::Cpu);
    let mut it = words.iter();
    while let Some(word) = it.next() {
        let value = it.clone().next();
        match (word.as_str(), value) {
            ("-n", Some(v)) if v.parse::<u32>().is_ok_and(|n| n > 0) => frames = v.parse().unwrap_or(0),
            ("-d", Some(v)) if v.parse::<u64>().is_ok_and(|n| (1..=60).contains(&n)) => delay = v.parse().unwrap_or(1),
            ("-s", Some(v)) if matches!(v.as_str(), "cpu" | "time" | "state") => {
                sort = match v.as_str() {
                    "time" => Sort::Time,
                    "state" => Sort::State,
                    _ => Sort::Cpu,
                }
            }
            _ => return usage(),
        }
        it.next();
    }
    let interactive = frames == 0;
    let lines = if console::capturing() { 24 } else { console::rows().clamp(12, 80) };
    // the first frame shows the load since boot
    let mut previous = Snapshot::default();
    let mut shown = 0;
    let mut sorted_now = false;
    loop {
        if interactive {
            console::CONSOLE.lock().clear();
        }
        let current = frame(&previous, sort, lines, interactive);
        if !sorted_now {
            previous = current;
        }
        sorted_now = false;
        shown += 1;
        if !interactive && shown >= frames {
            return;
        }
        let end = cpu::Deadline::after_ms(delay * 1000);
        while !end.expired() {
            if script::interrupted() {
                return;
            }
            match input::next_char(input::Target::CONSOLE) {
                Some('q' | 'Q' | '\x03') => return,
                Some('s' | 'S') => {
                    sort = sort.next();
                    sorted_now = true;
                    break;
                }
                Some(_) => {}
                None => task::sleep(1),
            }
        }
    }
}
