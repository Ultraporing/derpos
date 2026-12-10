//! The numbers of the task manager, taken once a second while it is open: the same sources as `top` (the busy and
//! idle ticks of every CPU, the thread list, the heap) plus the programs of `ps` (`process::job_stats`) and the
//! byte counters of the disks and the network card. One sample reads atomics, takes the run queue locks once
//! (`task::threads`) and the job list briefly; nothing is counted while the window is closed.

use crate::task::{self, Kind};
use crate::{block, cpu, mem, net, process};
use alloc::string::String;
use alloc::vec::Vec;

/// Seconds of history the graphs show.
pub const HISTORY: usize = 60;

/// The last `HISTORY` values of one series, the oldest first.
#[derive(Clone, Default)]
pub struct Ring {
    values: Vec<u64>,
}

impl Ring {
    pub fn push(&mut self, value: u64) {
        if self.values.len() == HISTORY {
            self.values.remove(0);
        }
        self.values.push(value);
    }

    pub fn values(&self) -> &[u64] {
        &self.values
    }

    pub fn last(&self) -> u64 {
        self.values.last().copied().unwrap_or(0)
    }

    pub fn max(&self) -> u64 {
        self.values.iter().copied().max().unwrap_or(0)
    }
}

/// One line of the process table.
#[derive(Clone)]
pub struct Row {
    /// The number of `ps` and `kill`; 0 for the kernel.
    pub pid: u32,
    pub name: String,
    pub owner: String,
    /// Share of all CPUs in the last second, in tenths of a percent.
    pub cpu: u64,
    /// Bytes.
    pub memory: u64,
    pub threads: u32,
    pub state: &'static str,
    /// The kernel's own threads: they cannot be ended.
    pub kernel: bool,
}

/// What the last sample saw, and the history of the graphs.
#[derive(Default)]
pub struct Sampler {
    second: Option<u64>,
    at: u64,
    cpus: Vec<(u64, u64)>,
    threads: Vec<(usize, u64)>,
    disk: (u64, u64),
    net: (u64, u64),
    /// Per CPU, in tenths of a percent.
    pub cpu: Vec<Ring>,
    pub total: Ring,
    /// Used heap in tenths of a percent.
    pub memory: Ring,
    /// Bytes per second.
    pub disk_read: Ring,
    pub disk_write: Ring,
    pub net_in: Ring,
    pub net_out: Ring,
    /// Heap (used, total) in bytes.
    pub heap: (u64, u64),
    pub rows: Vec<Row>,
    /// Samples taken: the first one only sets the starting point of the rates.
    pub count: u64,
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

/// The share of `elapsed` ticks on `cpus` CPUs, in tenths of a percent.
fn permille(ticks: u64, elapsed: u64, cpus: u64) -> u64 {
    (ticks * 1000 / (elapsed * cpus).max(1)).min(1000)
}

fn rate(now: u64, before: u64, elapsed: u64) -> u64 {
    now.saturating_sub(before) * cpu::TIMER_HZ / elapsed.max(1)
}

/// Who a program belongs to: its console, the terminal window that runs it, the user of the session.
fn owner(console: u8, terminal: Option<u8>, user: &Option<String>) -> String {
    let mut s = alloc::format!("tty{}", console as u32 + 1);
    if let Some(t) = terminal {
        s += &alloc::format!(" term{}", t as u32 + 1);
    }
    if let Some(u) = user {
        s += &alloc::format!(" {u}");
    }
    s
}

impl Sampler {
    /// Takes a sample if a new second has begun. True if it did.
    pub fn tick(&mut self) -> bool {
        let now = cpu::ticks();
        let second = now / cpu::TIMER_HZ;
        if self.second == Some(second) {
            return false;
        }
        self.second = Some(second);
        self.sample(now);
        true
    }

    fn sample(&mut self, now: u64) {
        let first = self.count == 0;
        self.count += 1;
        let elapsed = if first { now.max(1) } else { now.saturating_sub(self.at).max(1) };
        let cpus = task::cpu_ticks();
        let threads = task::threads();
        let (free, total) = mem::stats();
        let disk = block::io_bytes();
        let traffic = net::traffic();
        // per CPU: the share of its own ticks it was busy
        let mut busy_sum = (0, 0);
        self.cpu.resize(cpus.len(), Ring::default());
        for (n, &(busy, idle)) in cpus.iter().enumerate() {
            let (before_busy, before_idle) = if first { (0, 0) } else { self.cpus.get(n).copied().unwrap_or((0, 0)) };
            let (b, i) = (busy.saturating_sub(before_busy), idle.saturating_sub(before_idle));
            busy_sum = (busy_sum.0 + b, busy_sum.1 + b + i);
            if !first {
                self.cpu[n].push(permille(b, b + i, 1));
            }
        }
        let used = (total - free) as u64;
        self.heap = (used, total as u64);
        if !first {
            self.total.push(permille(busy_sum.0, busy_sum.1, 1));
            self.memory.push(permille(used, total as u64, 1));
            self.disk_read.push(rate(disk.0, self.disk.0, elapsed));
            self.disk_write.push(rate(disk.1, self.disk.1, elapsed));
            self.net_in.push(rate(traffic.0, self.net.0, elapsed));
            self.net_out.push(rate(traffic.1, self.net.1, elapsed));
        }
        let ncpu = cpus.len().max(1) as u64;
        let delta = |id: usize, ticks: u64| {
            let before = if first { 0 } else { self.threads.iter().find(|p| p.0 == id).map_or(0, |p| p.1) };
            ticks.saturating_sub(before)
        };
        let user = crate::session::logged_in();
        let jobs =
            if crate::session::require(crate::session::Right::Run).is_ok() { process::job_stats() } else { Vec::new() };
        let mut rows = Vec::with_capacity(jobs.len() + 1);
        let mut program_memory = 0;
        for job in jobs.iter().filter(|j| j.exit.is_none()) {
            let mine = threads.iter().filter(|t| t.process.is_some_and(|p| job.addresses.contains(&p)));
            let (mut ticks, mut state) = (0, if job.addresses.is_empty() { "starting" } else { "done" });
            for t in mine {
                ticks += delta(t.id, t.ticks);
                if state_order(t.state) < state_order(state) {
                    state = t.state;
                }
            }
            program_memory += job.memory;
            rows.push(Row {
                pid: job.id,
                name: job.name.clone(),
                owner: owner(job.console, job.terminal, &user),
                cpu: permille(ticks, elapsed, ncpu),
                memory: job.memory,
                threads: job.threads,
                state,
                kernel: false,
            });
        }
        let kernel = threads.iter().filter(|t| t.kind == Kind::Kernel);
        let (mut ticks, mut count) = (0, 0);
        for t in kernel {
            ticks += delta(t.id, t.ticks);
            count += 1;
        }
        rows.push(Row {
            pid: 0,
            name: String::from("DerpOS kernel"),
            owner: String::from("system"),
            cpu: permille(ticks, elapsed, ncpu),
            memory: used.saturating_sub(program_memory),
            threads: count,
            state: "running",
            kernel: true,
        });
        self.rows = rows;
        self.at = now;
        self.cpus = cpus;
        self.threads = threads.iter().map(|t| (t.id, t.ticks)).collect();
        self.disk = disk;
        self.net = traffic;
    }
}

/// Bytes in a short form: 512 B, 12.5 KiB, 3.0 MiB, 1.2 GiB.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut unit = 0;
    let mut tenths = n * 10;
    while tenths >= 10240 && unit + 1 < UNITS.len() {
        tenths /= 1024;
        unit += 1;
    }
    if unit == 0 { alloc::format!("{n} B") } else { alloc::format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit]) }
}

/// Tenths of a percent as "12.3%".
pub fn percent(permille: u64) -> String {
    alloc::format!("{}.{}%", permille / 10, permille % 10)
}
