//! Elliptic curve key exchange. Operations per second, not bytes.
use super::{Case, Prepared, Unit};
use crate::crypto::x25519;

fn prepare() -> Prepared {
    Prepared { input: (0..64).map(|n| (n * 7 + 3) as u8).collect(), work: 1 }
}

fn run(data: &[u8]) -> u64 {
    let (scalar, point) = (<[u8; 32]>::try_from(&data[..32]).unwrap(), <[u8; 32]>::try_from(&data[32..64]).unwrap());
    x25519::x25519(&scalar, &point)[0] as u64
}

pub const CASES: &[Case] = &[Case { group: "x25519", name: "5x51 limbs", requires: super::always, unit: Unit::Ops, prepare, run }];
