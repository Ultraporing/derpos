//! ECDSA signature check on NIST P-256 (FIPS 186-4), affine coordinates. Slow
//! but simple; the numbers are public.

use super::bignum::Field;
use super::der;
use alloc::vec::Vec;

const P: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xff, 0xff, 0xff, 0xff,
];
const N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17,
    0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];
const B: [u8; 32] = [
    0x5a, 0xc6, 0x35, 0xd8, 0xaa, 0x3a, 0x93, 0xe7, 0xb3, 0xeb, 0xbd, 0x55, 0x76, 0x98, 0x86, 0xbc, 0x65, 0x1d, 0x06, 0xb0, 0xcc, 0x53,
    0xb0, 0xf6, 0x3b, 0xce, 0x3c, 0x3e, 0x27, 0xd2, 0x60, 0x4b,
];
const GX: [u8; 32] = [
    0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2, 0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb,
    0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96,
];
const GY: [u8; 32] = [
    0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f, 0x9e, 0x16, 0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31,
    0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68, 0x37, 0xbf, 0x51, 0xf5,
];

type Number = Vec<u32>;
type Point = Option<(Number, Number)>; // None: the point at infinity

struct Curve {
    p: Field,
    b: Number,
}

impl Curve {
    fn on_curve(&self, x: &Number, y: &Number) -> bool {
        let f = &self.p;
        let x2 = f.mul(x, x);
        let x3 = f.mul(&x2, x);
        let three_x = f.add(&f.add(x, x), x);
        let rhs = f.add(&f.sub(&x3, &three_x), &self.b);
        f.mul(y, y) == rhs
    }

    fn add(&self, a: &Point, b: &Point) -> Point {
        let f = &self.p;
        let (Some((x1, y1)), Some((x2, y2))) = (a, b) else { return a.clone().or_else(|| b.clone()) };
        let slope = if x1 == x2 {
            if y1 != y2 || f.is_zero(y1) {
                return None; // P + (-P)
            }
            // (3x^2 - 3) / 2y
            let x_squared = f.mul(x1, x1);
            let three = f.add(&f.add(&x_squared, &x_squared), &x_squared);
            let top = f.sub(&three, &f.add(&f.add(&f.one(), &f.one()), &f.one()));
            f.mul(&top, &f.invert(&f.add(y1, y1)))
        } else {
            f.mul(&f.sub(y2, y1), &f.invert(&f.sub(x2, x1)))
        };
        let x3 = f.sub(&f.sub(&f.mul(&slope, &slope), x1), x2);
        let y3 = f.sub(&f.mul(&slope, &f.sub(x1, &x3)), y1);
        Some((x3, y3))
    }

    fn multiply(&self, scalar: &[u8], point: &Point) -> Point {
        let mut result: Point = None;
        for byte in scalar {
            for bit in (0..8).rev() {
                result = self.add(&result, &result);
                if byte >> bit & 1 == 1 {
                    result = self.add(&result, point);
                }
            }
        }
        result
    }
}

/// Checks an ECDSA signature (DER encoded) over a hash with a public key given
/// as an uncompressed point (04 || x || y). Longer hashes are cut to 32 bytes.
pub fn verify(public_key: &[u8], hash: &[u8], signature: &[u8]) -> bool {
    check(public_key, hash, signature).unwrap_or(false)
}

fn check(public_key: &[u8], hash: &[u8], signature: &[u8]) -> Option<bool> {
    if public_key.len() != 65 || public_key[0] != 4 {
        return None;
    }
    let p = Field::new(&P)?;
    let curve = Curve { b: p.from_bytes(&B)?, p };
    let q: Point = Some((curve.p.from_bytes_exact(&public_key[1..33])?, curve.p.from_bytes_exact(&public_key[33..])?));
    if let Some((x, y)) = &q {
        if !curve.on_curve(x, y) {
            return Some(false);
        }
    }
    let (sequence, rest) = der::expect(signature, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (r, tail) = der::unsigned(sequence)?;
    let (s, tail) = der::unsigned(tail)?;
    if !tail.is_empty() {
        return None;
    }
    let n = Field::new(&N)?;
    let (r_n, s_n) = (n.from_bytes_exact(r)?, n.from_bytes_exact(s)?);
    if n.is_zero(&r_n) || n.is_zero(&s_n) {
        return Some(false);
    }
    let e = n.from_bytes(&hash[..hash.len().min(32)])?;
    let w = n.invert(&s_n);
    let u1 = n.to_bytes(&n.mul(&e, &w));
    let u2 = n.to_bytes(&n.mul(&r_n, &w));
    let g: Point = Some((curve.p.from_bytes(&GX)?, curve.p.from_bytes(&GY)?));
    let point = curve.add(&curve.multiply(&u1, &g), &curve.multiply(&u2, &q));
    let (x, _) = point?;
    // x mod n == r
    let x_bytes = curve.p.to_bytes(&x);
    let x_mod_n = n.from_bytes(&x_bytes)?;
    Some(x_mod_n == r_n)
}
