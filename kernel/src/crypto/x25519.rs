//! X25519 key exchange (RFC 7748) on 5 x 51-bit limbs.

type Fe = [u64; 5];
const MASK51: u64 = (1 << 51) - 1;

fn fe_carry(mut a: Fe) -> Fe {
    for _ in 0..2 {
        let c = a[0] >> 51;
        a[0] &= MASK51;
        a[1] += c;
        let c = a[1] >> 51;
        a[1] &= MASK51;
        a[2] += c;
        let c = a[2] >> 51;
        a[2] &= MASK51;
        a[3] += c;
        let c = a[3] >> 51;
        a[3] &= MASK51;
        a[4] += c;
        let c = a[4] >> 51;
        a[4] &= MASK51;
        a[0] += c * 19;
    }
    a
}

fn fe_add(a: &Fe, b: &Fe) -> Fe {
    fe_carry([a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3], a[4] + b[4]])
}

fn fe_sub(a: &Fe, b: &Fe) -> Fe {
    // plus 2p, so that no limb goes below zero
    fe_carry([
        a[0] + 0xFFFFFFFFFFFDA - b[0],
        a[1] + 0xFFFFFFFFFFFFE - b[1],
        a[2] + 0xFFFFFFFFFFFFE - b[2],
        a[3] + 0xFFFFFFFFFFFFE - b[3],
        a[4] + 0xFFFFFFFFFFFFE - b[4],
    ])
}

fn fe_mul(a: &Fe, b: &Fe) -> Fe {
    let m = |x: u64, y: u64| x as u128 * y as u128;
    let (b1, b2, b3, b4) = (b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19);
    let mut r = [
        m(a[0], b[0]) + m(a[1], b4) + m(a[2], b3) + m(a[3], b2) + m(a[4], b1),
        m(a[0], b[1]) + m(a[1], b[0]) + m(a[2], b4) + m(a[3], b3) + m(a[4], b2),
        m(a[0], b[2]) + m(a[1], b[1]) + m(a[2], b[0]) + m(a[3], b4) + m(a[4], b3),
        m(a[0], b[3]) + m(a[1], b[2]) + m(a[2], b[1]) + m(a[3], b[0]) + m(a[4], b4),
        m(a[0], b[4]) + m(a[1], b[3]) + m(a[2], b[2]) + m(a[3], b[1]) + m(a[4], b[0]),
    ];
    let mut carry = 0u128;
    for limb in r.iter_mut() {
        *limb += carry;
        carry = *limb >> 51;
        *limb &= MASK51 as u128;
    }
    let mut out = [r[0] as u64, r[1] as u64, r[2] as u64, r[3] as u64, r[4] as u64];
    out[0] += carry as u64 * 19;
    fe_carry(out)
}

fn fe_from_bytes(bytes: &[u8; 32]) -> Fe {
    let word = |i: usize| u64::from_le_bytes(bytes[8 * i..8 * i + 8].try_into().unwrap());
    let (w0, w1, w2, w3) = (word(0), word(1), word(2), word(3) & 0x7FFF_FFFF_FFFF_FFFF);
    [
        w0 & MASK51,
        (w0 >> 51 | w1 << 13) & MASK51,
        (w1 >> 38 | w2 << 26) & MASK51,
        (w2 >> 25 | w3 << 39) & MASK51,
        (w3 >> 12) & MASK51,
    ]
}

fn fe_to_bytes(a: &Fe) -> [u8; 32] {
    let mut t = fe_carry(*a);
    // subtract p if t >= p
    let mut q = (t[0] + 19) >> 51;
    for limb in &t[1..] {
        q = (limb + q) >> 51;
    }
    t[0] += 19 * q;
    let mut carry = 0;
    for limb in t.iter_mut() {
        *limb += carry;
        carry = *limb >> 51;
        *limb &= MASK51;
    }
    let words = [t[0] | t[1] << 51, t[1] >> 13 | t[2] << 38, t[2] >> 26 | t[3] << 25, t[3] >> 39 | t[4] << 12];
    let mut out = [0u8; 32];
    for (i, w) in words.iter().enumerate() {
        out[8 * i..8 * i + 8].copy_from_slice(&w.to_le_bytes());
    }
    out
}

fn fe_swap(swap: u64, a: &mut Fe, b: &mut Fe) {
    let mask = 0u64.wrapping_sub(swap);
    for i in 0..5 {
        let x = mask & (a[i] ^ b[i]);
        a[i] ^= x;
        b[i] ^= x;
    }
}

/// z^(p-2), p = 2^255 - 19: bits 254..5 set, then 0 1 0 1 1.
fn fe_invert(z: &Fe) -> Fe {
    let mut result: Fe = [1, 0, 0, 0, 0];
    for bit in (0..=254).rev() {
        result = fe_mul(&result, &result);
        if bit >= 5 || bit == 3 || bit == 1 || bit == 0 {
            result = fe_mul(&result, z);
        }
    }
    result
}

/// The X25519 function of RFC 7748.
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x1 = fe_from_bytes(point);
    let (mut x2, mut z2, mut x3, mut z3): (Fe, Fe, Fe, Fe) = ([1, 0, 0, 0, 0], [0; 5], x1, [1, 0, 0, 0, 0]);
    let a24: Fe = [121665, 0, 0, 0, 0];
    let mut swap = 0u64;
    for t in (0..=254).rev() {
        let bit = (k[t / 8] >> (t % 8) & 1) as u64;
        swap ^= bit;
        fe_swap(swap, &mut x2, &mut x3);
        fe_swap(swap, &mut z2, &mut z3);
        swap = bit;
        let a = fe_add(&x2, &z2);
        let aa = fe_mul(&a, &a);
        let b = fe_sub(&x2, &z2);
        let bb = fe_mul(&b, &b);
        let e = fe_sub(&aa, &bb);
        let c = fe_add(&x3, &z3);
        let d = fe_sub(&x3, &z3);
        let da = fe_mul(&d, &a);
        let cb = fe_mul(&c, &b);
        let sum = fe_add(&da, &cb);
        x3 = fe_mul(&sum, &sum);
        let difference = fe_sub(&da, &cb);
        z3 = fe_mul(&x1, &fe_mul(&difference, &difference));
        x2 = fe_mul(&aa, &bb);
        z2 = fe_mul(&e, &fe_add(&aa, &fe_mul(&a24, &e)));
    }
    fe_swap(swap, &mut x2, &mut x3);
    fe_swap(swap, &mut z2, &mut z3);
    fe_to_bytes(&fe_mul(&x2, &fe_invert(&z2)))
}

/// The public key for a private one (the base point has u = 9).
pub fn x25519_public(secret: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(secret, &base)
}
