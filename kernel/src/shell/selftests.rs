//! The test commands of the shell: memtest, selftest, threadtest.

use super::{complete, mux};
use crate::sync::Mutex;
use crate::{clock, cpu, crypto, keymap, mem, println, process, settings, task};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub(super) fn memtest() -> bool {
    let before = mem::stats().0;
    {
        let a: Vec<u8> = alloc::vec![1; 100];
        let b: Vec<u8> = alloc::vec![2; 5_000_000];
        if a[99] != 1 || b[4_999_999] != 2 || a.as_ptr() == b.as_ptr() {
            return false;
        }
    }
    mem::stats().0 == before
}

pub(super) fn selftest() {
    let mut results = crypto::selftest::run();
    results.extend(crate::hw::selftest());
    results.extend(clock::check::selftest());
    results.extend(keymap::selftest());
    results.extend(settings::selftest());
    results.push(("login: store, rights, backoff", crate::session::selftest()));
    results.push(("clipboard: a late text replaces no newer one", crate::clipboard::selftest()));
    results.push((
        "usb: tablet report descriptor, hostile hub descriptors, UAS status units, sense data",
        crate::usb::selftest(),
    ));
    results.push(("display: the file of the resolution", crate::resolution::selftest()));
    #[cfg(feature = "linux-drivers")]
    results.push(("drivers: matching of device names", crate::lx::selftest()));
    results.push(("firmware: manifests, hostile lines, hashes, device patterns", crate::firmware::selftest()));
    results.push(("input: keys DerpOS types itself are no answer", crate::input::selftest()));
    results.push(("location: answer and settings", crate::location::selftest()));
    results.push((
        "web and tls: redirects keep encryption, chunked bodies, download pace, handshake order",
        crate::web::selftest() && crate::tls::selftest(),
    ));
    results.push(("ntfs: an unfinished log is noticed", crate::ntfs::logfile::selftest()));
    results.push(("xfs: an unfinished log is noticed", crate::xfs::log::selftest()));
    results.push(("xfs: checksums, shared blocks and folder formats", crate::xfs::write_selftest()));
    results.push(("debug: a breakpoint in kernel code is passed", crate::task::debug_selftest()));
    results.push(("msr: a refused register read or write comes back", crate::cpu::msr::selftest()));
    results.push(("pmu: raw events hold no reserved bit", crate::cpu::pmu::selftest()));
    results.extend(crate::power::selftest());
    results.push(("aes and aes-xts", crypto::aes::selftest() && crypto::xts::selftest()));
    results
        .push(("blake2b and argon2 (rfc 7693, rfc 9106)", crypto::blake2b::selftest() && crypto::argon2::selftest()));
    results.push(("luks: hostile headers and luks2 json", crate::luks::selftest()));
    results.push((
        "bitlocker: aes-ccm, recovery keys, sector ciphers, hostile metadata, startup key files",
        crate::bitlocker::selftest(),
    ));
    results.push(("shell: tab completion table and words", complete::selftest()));
    results.push(("highlight: tokenizers and hostile lines", crate::highlight::selftest()));
    results.push(("volumes: names, hostile labels, boot file guard", crate::files::selftest()));
    results.push(("filesystems: sizes chosen by programs are bounded", crate::fs::selftest()));
    results.push(("disk cache: read-ahead for large sequential reads", crate::cache::selftest()));
    results.push(("mprotect: driver memory keeps its caching", process::device_bits_selftest()));
    results.push(("windows programs: drive letters of an installation, environment", process::winapi_selftest()));
    results.push(("batch files: steps, variables, loops, calls, hostile lines", crate::batch::selftest()));
    results.push(("mux: pane layout, borders, arrow moves", mux::selftest()));
    results.push((
        "arithmetic: $(( )) operators, precedence, overflow and bad input",
        crate::arith::selftest() && crate::script::pattern_selftest(),
    ));
    results.push((
        "tcp: reassembly, closed connections, the MSS option of an untrusted SYN-ACK",
        crate::net::tcp_selftest(),
    ));
    results
        .push(("interrupt storms: a vector is switched off after a window of unclaimed ones", crate::irq::selftest()));
    results.push(("sound: mixer, volumes, saturation, rate conversion, codec graph", crate::hda::selftest()));
    results.push(("i18n texts in en and de, desktop themes", crate::i18n::selftest() && crate::gui::theme::selftest()));
    for (name, _) in results.iter().filter(|(_, passed)| !passed) {
        println!("FAILED: {name}");
    }
    let passed = results.iter().filter(|(_, passed)| *passed).count();
    println!("selftest: {passed} of {} passed", results.len());
}

/// Runs threads that share the heap and a counter, and reports where they ran.
pub(super) fn threadtest() {
    const THREADS: usize = 16;
    const ROUNDS: usize = 2000;
    let counter = Arc::new(Mutex::new(0usize));
    let cpus_used = Arc::new(AtomicU64::new(0));
    let broken = Arc::new(AtomicU64::new(0));
    let started = cpu::ticks();
    let handles: Vec<task::Handle> = (0..THREADS)
        .map(|n| {
            let (counter, cpus_used, broken) = (counter.clone(), cpus_used.clone(), broken.clone());
            task::spawn(move || {
                for round in 0..ROUNDS {
                    let data = alloc::vec![(n + round) as u8; 512 + round % 3000];
                    if crypto::sha256::sha256(&data) != crypto::sha256::sha256(&data.clone()) {
                        broken.fetch_add(1, Ordering::Relaxed);
                    }
                    *counter.lock() += 1;
                    cpus_used.fetch_or(1 << task::current_cpu(), Ordering::Relaxed);
                    if round % 500 == 0 {
                        task::sleep(1);
                    }
                }
            })
        })
        .collect();
    handles.iter().for_each(task::Handle::join);
    let total = *counter.lock();
    let ok = total == THREADS * ROUNDS && broken.load(Ordering::Relaxed) == 0;
    println!(
        "threadtest: {} ({total} steps, {} CPU(s) used, {} ticks)",
        if ok { "OK" } else { "FAILED" },
        cpus_used.load(Ordering::Relaxed).count_ones(),
        cpu::ticks() - started
    );
}
