//! Integers modulo an odd number, for RSA and elliptic curves: Montgomery
//! multiplication on 32-bit limbs (little endian). Numbers are public here
//! (signature checks), so nothing is done to hide timing.

use alloc::vec;
use alloc::vec::Vec;

pub struct Field {
    n: Vec<u32>,
    n0: u32,        // -n^-1 mod 2^32
    r2: Vec<u32>,   // R^2 mod n, R = 2^(32 limbs)
    one: Vec<u32>,  // R mod n: the number 1 in Montgomery form
}

fn greater_or_equal(a: &[u32], b: &[u32]) -> bool {
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

/// a -= b; the borrow out.
fn subtract(a: &mut [u32], b: &[u32]) -> bool {
    let mut borrow = 0i64;
    for i in 0..a.len() {
        let d = a[i] as i64 - b[i] as i64 - borrow;
        a[i] = d as u32;
        borrow = (d < 0) as i64;
    }
    borrow != 0
}

/// a += b; the carry out.
fn add(a: &mut [u32], b: &[u32]) -> bool {
    let mut carry = 0u64;
    for i in 0..a.len() {
        let s = a[i] as u64 + b[i] as u64 + carry;
        a[i] = s as u32;
        carry = s >> 32;
    }
    carry != 0
}

impl Field {
    /// `modulus` is big endian and must be odd and larger than 1.
    pub fn new(modulus: &[u8]) -> Option<Field> {
        let start = modulus.iter().position(|&b| b != 0)?;
        let modulus = &modulus[start..];
        if modulus.last()? & 1 == 0 || modulus == [1] {
            return None;
        }
        let k = modulus.len().div_ceil(4);
        let n = Self::limbs(modulus, k);
        let mut inverse = 1u32; // Newton: each round doubles the correct bits
        for _ in 0..5 {
            inverse = inverse.wrapping_mul(2u32.wrapping_sub(n[0].wrapping_mul(inverse)));
        }
        let mut field = Field { n, n0: inverse.wrapping_neg(), r2: Vec::new(), one: Vec::new() };
        // R mod n and R^2 mod n by doubling 1
        let mut x = vec![0u32; k];
        x[0] = 1;
        for round in 0..64 * k {
            field.double(&mut x);
            if round == 32 * k - 1 {
                field.one = x.clone();
            }
        }
        field.r2 = x;
        Some(field)
    }

    fn limbs(bytes: &[u8], k: usize) -> Vec<u32> {
        let mut out = vec![0u32; k];
        for (i, &b) in bytes.iter().rev().enumerate() {
            out[i / 4] |= (b as u32) << (8 * (i % 4));
        }
        out
    }

    pub fn size(&self) -> usize {
        self.n.len() * 4
    }

    /// x = 2x mod n
    fn double(&self, x: &mut [u32]) {
        let mut carry = 0u32;
        for limb in x.iter_mut() {
            let next = *limb >> 31;
            *limb = *limb << 1 | carry;
            carry = next;
        }
        if carry != 0 || greater_or_equal(x, &self.n) {
            subtract(x, &self.n);
        }
    }

    /// a * b / R mod n for numbers in Montgomery form.
    pub fn mul(&self, a: &[u32], b: &[u32]) -> Vec<u32> {
        let k = self.n.len();
        let mut t = vec![0u32; k + 2];
        for i in 0..k {
            let mut carry = 0u64;
            for j in 0..k {
                let s = t[j] as u64 + a[j] as u64 * b[i] as u64 + carry;
                t[j] = s as u32;
                carry = s >> 32;
            }
            let s = t[k] as u64 + carry;
            t[k] = s as u32;
            t[k + 1] = (s >> 32) as u32;
            let m = t[0].wrapping_mul(self.n0);
            let s = t[0] as u64 + m as u64 * self.n[0] as u64;
            let mut carry = s >> 32;
            for j in 1..k {
                let s = t[j] as u64 + m as u64 * self.n[j] as u64 + carry;
                t[j - 1] = s as u32;
                carry = s >> 32;
            }
            let s = t[k] as u64 + carry;
            t[k - 1] = s as u32;
            t[k] = t[k + 1] + (s >> 32) as u32;
        }
        let top = t[k];
        t.truncate(k);
        if top != 0 || greater_or_equal(&t, &self.n) {
            subtract(&mut t, &self.n);
        }
        t
    }

    pub fn add(&self, a: &[u32], b: &[u32]) -> Vec<u32> {
        let mut r = a.to_vec();
        if add(&mut r, b) || greater_or_equal(&r, &self.n) {
            subtract(&mut r, &self.n);
        }
        r
    }

    pub fn sub(&self, a: &[u32], b: &[u32]) -> Vec<u32> {
        let mut r = a.to_vec();
        if subtract(&mut r, b) {
            add(&mut r, &self.n);
        }
        r
    }

    pub fn one(&self) -> Vec<u32> {
        self.one.clone()
    }

    pub fn zero(&self) -> Vec<u32> {
        vec![0; self.n.len()]
    }

    pub fn is_zero(&self, a: &[u32]) -> bool {
        a.iter().all(|&l| l == 0)
    }

    /// A big endian number into Montgomery form, reduced mod n. None if it has more limbs than n.
    pub fn from_bytes(&self, bytes: &[u8]) -> Option<Vec<u32>> {
        let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
        let bytes = &bytes[start..];
        if bytes.len() > self.size() {
            return None;
        }
        // reduce bit by bit: x = 2x + bit mod n
        let mut x = vec![0u32; self.n.len()];
        let mut one = x.clone();
        one[0] = 1;
        for byte in bytes {
            for bit in (0..8).rev() {
                self.double(&mut x);
                if byte >> bit & 1 == 1 && (add(&mut x, &one) || greater_or_equal(&x, &self.n)) {
                    subtract(&mut x, &self.n);
                }
            }
        }
        Some(self.mul(&x, &self.r2))
    }

    /// Like `from_bytes`, but None unless the number is smaller than n.
    pub fn from_bytes_exact(&self, bytes: &[u8]) -> Option<Vec<u32>> {
        let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
        let bytes = &bytes[start..];
        if bytes.len() > self.size() || greater_or_equal(&Self::limbs(bytes, self.n.len()), &self.n) {
            return None;
        }
        self.from_bytes(bytes)
    }

    /// Out of Montgomery form, big endian, as long as n.
    pub fn to_bytes(&self, a: &[u32]) -> Vec<u8> {
        let mut unit = vec![0u32; self.n.len()];
        unit[0] = 1;
        let plain = self.mul(a, &unit);
        plain.iter().rev().flat_map(|l| l.to_be_bytes()).collect()
    }

    pub fn pow(&self, base: &[u32], exponent: &[u8]) -> Vec<u32> {
        let mut result = self.one();
        for byte in exponent {
            for bit in (0..8).rev() {
                result = self.mul(&result, &result);
                if byte >> bit & 1 == 1 {
                    result = self.mul(&result, base);
                }
            }
        }
        result
    }

    /// The modulus minus 2, big endian: the exponent of the inverse for a prime n.
    pub fn minus_two(&self) -> Vec<u8> {
        let mut bytes: Vec<u8> = self.n.iter().rev().flat_map(|l| l.to_be_bytes()).collect();
        let mut borrow = 2u16;
        for b in bytes.iter_mut().rev() {
            let d = *b as i16 - borrow as i16;
            *b = d as u8;
            borrow = (d < 0) as u16;
            if borrow == 0 {
                break;
            }
        }
        bytes
    }

    /// 1/a for a prime modulus.
    pub fn invert(&self, a: &[u32]) -> Vec<u32> {
        self.pow(a, &self.minus_two())
    }
}
