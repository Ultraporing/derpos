//! ECDSA signature checks on the NIST curves P-256 and P-384 (FIPS 186-4),
//! affine coordinates. Slow but simple; the numbers are public.

use super::bignum::Field;
use super::der;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Curve {
    P256,
    P384,
}

struct Params {
    p: Vec<u8>,
    n: Vec<u8>,
    b: Vec<u8>,
    gx: Vec<u8>,
    gy: Vec<u8>,
    size: usize, // bytes of a coordinate
}

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().collect();
    digits.chunks(2).map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap()).collect()
}

impl Curve {
    /// Bytes of a coordinate; a public key is 1 + 2 * this.
    pub fn size(self) -> usize {
        match self {
            Curve::P256 => 32,
            Curve::P384 => 48,
        }
    }

    fn params(self) -> Params {
        match self {
            Curve::P256 => Params {
                p: hex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff"),
                n: hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551"),
                b: hex("5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b"),
                gx: hex("6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296"),
                gy: hex("4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"),
                size: 32,
            },
            Curve::P384 => Params {
                p: hex(
                    "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
                ),
                n: hex(
                    "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
                ),
                b: hex(
                    "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
                ),
                gx: hex(
                    "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
                ),
                gy: hex(
                    "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
                ),
                size: 48,
            },
        }
    }
}

type Number = Vec<u32>;
type Point = Option<(Number, Number)>; // None: the point at infinity

struct Arithmetic {
    p: Field,
    b: Number,
}

impl Arithmetic {
    fn on_curve(&self, x: &Number, y: &Number) -> bool {
        let f = &self.p;
        let x3 = f.mul(&f.mul(x, x), x);
        let three_x = f.add(&f.add(x, x), x);
        f.mul(y, y) == f.add(&f.sub(&x3, &three_x), &self.b)
    }

    fn add(&self, a: &Point, b: &Point) -> Point {
        let f = &self.p;
        let (Some((x1, y1)), Some((x2, y2))) = (a, b) else { return a.clone().or_else(|| b.clone()) };
        let slope = if x1 == x2 {
            if y1 != y2 || f.is_zero(y1) {
                return None; // P + (-P)
            }
            // (3x^2 - 3) / 2y, the curve's a being -3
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
/// as an uncompressed point (04 || x || y). Longer hashes are cut to the size of the curve.
pub fn verify(curve: Curve, public_key: &[u8], hash: &[u8], signature: &[u8]) -> bool {
    check(curve, public_key, hash, signature).unwrap_or(false)
}

fn check(curve: Curve, public_key: &[u8], hash: &[u8], signature: &[u8]) -> Option<bool> {
    let params = curve.params();
    let size = params.size;
    if public_key.len() != 1 + 2 * size || public_key[0] != 4 {
        return None;
    }
    let p = Field::new(&params.p)?;
    let math = Arithmetic { b: p.from_bytes(&params.b)?, p };
    let (qx, qy) =
        (math.p.from_bytes_exact(&public_key[1..1 + size])?, math.p.from_bytes_exact(&public_key[1 + size..])?);
    if !math.on_curve(&qx, &qy) {
        return Some(false);
    }
    let q: Point = Some((qx, qy));
    let (sequence, rest) = der::expect(signature, 0x30)?;
    if !rest.is_empty() {
        return None;
    }
    let (r, tail) = der::unsigned(sequence)?;
    let (s, tail) = der::unsigned(tail)?;
    if !tail.is_empty() {
        return None;
    }
    let n = Field::new(&params.n)?;
    let (r_n, s_n) = (n.from_bytes_exact(r)?, n.from_bytes_exact(s)?);
    if n.is_zero(&r_n) || n.is_zero(&s_n) {
        return Some(false);
    }
    let e = n.from_bytes(&hash[..hash.len().min(size)])?;
    let w = n.invert(&s_n);
    let u1 = n.to_bytes(&n.mul(&e, &w));
    let u2 = n.to_bytes(&n.mul(&r_n, &w));
    let g: Point = Some((math.p.from_bytes(&params.gx)?, math.p.from_bytes(&params.gy)?));
    let (x, _) = math.add(&math.multiply(&u1, &g), &math.multiply(&u2, &q))?;
    Some(n.from_bytes(&math.p.to_bytes(&x))? == r_n)
}
