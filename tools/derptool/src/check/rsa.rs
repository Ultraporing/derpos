//! Big-integer modular exponentiation (Montgomery, u64 limbs) for RSA, std only.
//! Not constant time: sign only on a machine you trust (same as the Python original).

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Big(Vec<u64>); // little endian limbs, no trailing zero limbs

impl Big {
    pub fn from_be(bytes: &[u8]) -> Big {
        let mut limbs = vec![0u64; bytes.len().div_ceil(8)];
        for (i, b) in bytes.iter().rev().enumerate() {
            limbs[i / 8] |= (*b as u64) << (8 * (i % 8));
        }
        let mut r = Big(limbs);
        r.trim();
        r
    }

    fn trim(&mut self) {
        while self.0.last() == Some(&0) {
            self.0.pop();
        }
    }

    pub fn is_zero(&self) -> bool {
        self.0.is_empty()
    }

    pub fn bit_length(&self) -> usize {
        match self.0.last() {
            None => 0,
            Some(t) => 64 * (self.0.len() - 1) + 64 - t.leading_zeros() as usize,
        }
    }

    fn bit(&self, i: usize) -> bool {
        self.0.get(i / 64).is_some_and(|l| l >> (i % 64) & 1 != 0)
    }

    pub fn to_be(&self, size: usize) -> Vec<u8> {
        let mut out = vec![0u8; size];
        for i in 0..size {
            if let Some(l) = self.0.get(i / 8) {
                out[size - 1 - i] = (l >> (8 * (i % 8))) as u8;
            }
        }
        out
    }

    fn limbs_ge(a: &[u64], b: &[u64]) -> bool {
        for i in (0..a.len().max(b.len())).rev() {
            let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
            if x != y {
                return x > y;
            }
        }
        true
    }

    fn sub_in_place(a: &mut [u64], b: &[u64]) {
        let mut borrow = false;
        for i in 0..a.len() {
            let (d1, o1) = a[i].overflowing_sub(b.get(i).copied().unwrap_or(0));
            let (d2, o2) = d1.overflowing_sub(borrow as u64);
            a[i] = d2;
            borrow = o1 || o2;
        }
    }

    /// self^e mod n for an odd modulus n and self < n.
    pub fn modpow(&self, e: &Big, n: &Big) -> Option<Big> {
        if n.is_zero() || n.0[0] & 1 == 0 || Big::limbs_ge(&self.0, &n.0) {
            return None;
        }
        let k = n.0.len();
        let mut inv = 1u64; // Newton: inv = n0^-1 mod 2^64
        for _ in 0..6 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(n.0[0].wrapping_mul(inv)));
        }
        let n0inv = inv.wrapping_neg();
        let mul = |a: &[u64], b: &[u64]| -> Vec<u64> {
            let mut t = vec![0u64; k + 2];
            for i in 0..k {
                let mut carry = 0u64;
                for j in 0..k {
                    let s = t[j] as u128 + a[j] as u128 * b[i] as u128 + carry as u128;
                    t[j] = s as u64;
                    carry = (s >> 64) as u64;
                }
                let s = t[k] as u128 + carry as u128;
                t[k] = s as u64;
                t[k + 1] = (s >> 64) as u64;
                let m = t[0].wrapping_mul(n0inv);
                let s = t[0] as u128 + m as u128 * n.0[0] as u128;
                let mut carry = (s >> 64) as u64;
                for j in 1..k {
                    let s = t[j] as u128 + m as u128 * n.0[j] as u128 + carry as u128;
                    t[j - 1] = s as u64;
                    carry = (s >> 64) as u64;
                }
                let s = t[k] as u128 + carry as u128;
                t[k - 1] = s as u64;
                t[k] = t[k + 1] + (s >> 64) as u64;
            }
            t.truncate(k + 1);
            if t[k] != 0 || Big::limbs_ge(&t[..k], &n.0) {
                Big::sub_in_place(&mut t, &n.0);
            }
            t.truncate(k);
            t
        };
        // R^2 mod n with R = 2^(64k), by repeated doubling
        let mut r2 = vec![0u64; k + 1];
        r2[0] = 1;
        for _ in 0..128 * k {
            let mut carry = 0u64;
            for l in r2.iter_mut() {
                let next = *l >> 63;
                *l = *l << 1 | carry;
                carry = next;
            }
            if Big::limbs_ge(&r2, &n.0) {
                Big::sub_in_place(&mut r2, &n.0);
            }
        }
        r2.truncate(k);
        let mut base = self.0.clone();
        base.resize(k, 0);
        let base = mul(&base, &r2); // Montgomery form
        let mut one = vec![0u64; k];
        one[0] = 1;
        let mut acc = mul(&one, &r2);
        for i in (0..e.bit_length()).rev() {
            acc = mul(&acc, &acc);
            if e.bit(i) {
                acc = mul(&acc, &base);
            }
        }
        let mut r = Big(mul(&acc, &one));
        r.trim();
        Some(r)
    }
}
