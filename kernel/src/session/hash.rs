//! Password hashes: PBKDF2-HMAC-SHA256 with a random 16 byte salt. The number of rounds is measured once per boot
//! so that one guess costs about 100 ms on this machine, and is stored with every account.

use super::secret::wipe;
use super::store::{Account, Duress};
use crate::crypto::pbkdf2::pbkdf2_hmac_sha256;
use crate::{cpu, rng};
use core::sync::atomic::{AtomicU32, Ordering};

/// Bounds of the number of rounds. A stored count outside of them is refused (a crafted store must not be able
/// to hang the login, nor to make the hash cheap).
pub const MIN_ITERATIONS: u32 = 10_000;
pub const MAX_ITERATIONS: u32 = 2_000_000;
/// Wanted time for one hash.
const TARGET_MS: u64 = 100;
const PROBE_ROUNDS: u32 = 2000;

static MEASURED: AtomicU32 = AtomicU32::new(0);

/// The number of rounds for new hashes.
pub fn iterations() -> u32 {
    match MEASURED.load(Ordering::Relaxed) {
        0 => {
            let n = measure();
            MEASURED.store(n, Ordering::Relaxed);
            n
        }
        n => n,
    }
}

fn measure() -> u32 {
    let tsc = cpu::tsc_per_second();
    let mut key = [0u8; 32];
    let start = cpu::rdtsc();
    pbkdf2_hmac_sha256(b"calibration", b"DerpOS", PROBE_ROUNDS, &mut key);
    let elapsed = cpu::rdtsc().saturating_sub(start).max(1);
    wipe(&mut key);
    let wanted = u128::from(PROBE_ROUNDS) * u128::from(tsc) * u128::from(TARGET_MS) / 1000 / u128::from(elapsed);
    u32::try_from(wanted).unwrap_or(MAX_ITERATIONS).clamp(MIN_ITERATIONS, MAX_ITERATIONS)
}

/// Byte strings are equal; the time does not depend on where they differ.
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    let mut difference = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        difference |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    core::hint::black_box(difference) == 0
}

fn derive(password: &[u8], salt: &[u8; 16], iterations: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2_hmac_sha256(password, salt, iterations, &mut key);
    key
}

/// A new account with a fresh salt.
pub fn new_account(name: &str, password: &[u8]) -> Account {
    let salt = rng::bytes::<16>();
    let iterations = iterations();
    Account { name: alloc::string::String::from(name), iterations, salt, hash: derive(password, &salt, iterations) }
}

/// Does the password belong to the account? (The stored count was checked when the store was read.)
pub fn matches(account: &Account, password: &[u8]) -> bool {
    let mut key = derive(password, &account.salt, account.iterations.clamp(MIN_ITERATIONS, MAX_ITERATIONS));
    let same = equal(&key, &account.hash);
    wipe(&mut key);
    same
}

/// The same work as `matches` for a name that does not exist, so that the time does not tell.
pub fn waste(password: &[u8]) {
    let mut key = derive(password, &rng::bytes::<16>(), iterations());
    wipe(&mut key);
}

/// New duress credentials: one fresh salt for both, so that a check costs one hash like a password check.
pub fn new_duress(pin: &[u8], password: &[u8]) -> Duress {
    let salt = rng::bytes::<16>();
    let iterations = iterations();
    Duress { iterations, salt, pin: derive(pin, &salt, iterations), password: derive(password, &salt, iterations) }
}

/// Is `typed` the duress PIN or the duress password? One hash; both are compared, the second also when the first
/// matched, so the time does not tell which.
pub fn matches_duress(duress: &Duress, typed: &[u8]) -> bool {
    let mut key = derive(typed, &duress.salt, duress.iterations.clamp(MIN_ITERATIONS, MAX_ITERATIONS));
    let same = equal(&key, &duress.pin) | equal(&key, &duress.password);
    wipe(&mut key);
    same
}
