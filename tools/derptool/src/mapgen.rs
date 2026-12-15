//! `derptool mapgen <out>`: writes the land bitmap of the world map in the Settings app
//! (`kernel/src/gui/settings/land.bin`): 180 x 90 cells of two degrees, equirectangular, one bit per cell (1 land),
//! 23 bytes per row, the top row is 90..88 degrees north, the most significant bit is the westernmost cell.
//!
//! The land is the union of a few dozen coarse outlines (degrees east, degrees north, drawn from memory: good for
//! two degrees to the pixel, not for navigation) minus a few seas. Each cell is sampled 3 x 3 times and is land when
//! most samples are. Deterministic: the same output on every run.

mod continents;
mod islands;
mod water;

const WIDTH: usize = 180;
const HEIGHT: usize = 90;
const ROW_BYTES: usize = WIDTH.div_ceil(8);

type Poly = &'static [(f64, f64)];

/// The land outlines, in two lists: the continents, then the islands and Antarctica.
const LAND: [&[Poly]; 2] = [continents::CONTINENTS, islands::ISLANDS];

/// Even-odd rule.
fn inside(poly: Poly, lon: f64, lat: f64) -> bool {
    let mut odd = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let ((xi, yi), (xj, yj)) = (poly[i], poly[j]);
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            odd = !odd;
        }
        j = i;
    }
    odd
}

fn is_land(lon: f64, lat: f64) -> bool {
    LAND.iter().flat_map(|list| list.iter()).any(|p| inside(p, lon, lat))
        && !water::WATER.iter().any(|p| inside(p, lon, lat))
}

pub fn run(args: &[String]) -> i32 {
    let Some(out) = args.first() else {
        eprintln!("usage: derptool mapgen <land.bin>");
        return 2;
    };
    let mut bits = vec![0u8; ROW_BYTES * HEIGHT];
    let mut land_cells = 0;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let mut votes = 0;
            for sy in 0..3 {
                for sx in 0..3 {
                    let lon = -180.0 + 2.0 * (x as f64 + (sx as f64 + 0.5) / 3.0);
                    let lat = 90.0 - 2.0 * (y as f64 + (sy as f64 + 0.5) / 3.0);
                    votes += is_land(lon, lat) as u32;
                }
            }
            if votes >= 4 {
                bits[y * ROW_BYTES + x / 8] |= 0x80 >> (x % 8);
                land_cells += 1;
            }
        }
    }
    if let Err(e) = std::fs::write(out, &bits) {
        eprintln!("mapgen: {out}: {e}");
        return 1;
    }
    println!("mapgen: {out}: {} bytes, {land_cells} of {} cells are land", bits.len(), WIDTH * HEIGHT);
    if args.get(1).is_some_and(|a| a == "--show") {
        for y in 0..HEIGHT {
            let cell = |x: usize| if bits[y * ROW_BYTES + x / 8] & (0x80 >> (x % 8)) != 0 { '#' } else { '.' };
            println!("{}", (0..WIDTH).map(cell).collect::<String>());
        }
    }
    0
}
