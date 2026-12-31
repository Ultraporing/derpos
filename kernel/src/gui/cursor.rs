//! The pictures of the mouse pointer: the arrow (the rat theme's has a tail), the text cursor and the double arrows of
//! window edges. '#' outline, '.' fill.

use super::draw::{BLACK, Canvas};
use super::resize::Pointer;

const ARROW: [&[u8]; 19] = [
    b"#",
    b"##",
    b"#.#",
    b"#..#",
    b"#...#",
    b"#....#",
    b"#.....#",
    b"#......#",
    b"#.......#",
    b"#........#",
    b"#.....#####",
    b"#..#..#",
    b"#.# #..#",
    b"##  #..#",
    b"#    #..#",
    b"     #..#",
    b"      #..#",
    b"      #..#",
    b"       ##",
];

/// The rat theme's arrow: its stem is a tail that curls.
const TAIL: [&[u8]; 20] = [
    b"#",
    b"##",
    b"#.#",
    b"#..#",
    b"#...#",
    b"#....#",
    b"#.....#",
    b"#......#",
    b"#.......#",
    b"#........#",
    b"#.....#####",
    b"#..#..#",
    b"#.# #..#",
    b"##   #..#",
    b"#     #..#    ##",
    b"      #..#   #..#",
    b"       #..#   #.#",
    b"       #...###..#",
    b"        #......#",
    b"         ######",
];

/// The text cursor over the terminal and the editor.
const BEAM: [&[u8]; 17] = [
    b"### ###", b"#..#..#", b"###.###", b"  #.#", b"  #.#", b"  #.#", b"  #.#", b"  #.#", b"  #.#", b"  #.#", b"  #.#",
    b"  #.#", b"  #.#", b"  #.#", b"###.###", b"#..#..#", b"### ###",
];

/// Left and right; turned by a quarter it is up and down.
const STRAIGHT: [&[u8]; 9] = [
    b"    #       #",
    b"   ##       ##",
    b"  #.#       #.#",
    b" #..#########..#",
    b"#...............#",
    b" #..#########..#",
    b"  #.#       #.#",
    b"   ##       ##",
    b"    #       #",
];

/// Top left to bottom right; mirrored it is the other diagonal.
const DIAGONAL: [&[u8]; 15] = [
    b"########",
    b"#......#",
    b"#.....#",
    b"#....#",
    b"#.....#",
    b"#..#...#",
    b"#.# #...#",
    b"##   #...#   ##",
    b"      #...# #.#",
    b"       #...#..#",
    b"        #.....#",
    b"         #....#",
    b"        #.....#",
    b"       #......#",
    b"       ########",
];

impl Canvas {
    /// Draws the pointer with its hot spot at (x, y): the arrow's tip, the middle of a double arrow.
    pub(super) fn cursor(&mut self, x: i32, y: i32, picture: Pointer) {
        let fill = super::theme::palette().pointer;
        let (rows, hot): (&[&[u8]], (i32, i32)) = match picture {
            Pointer::Arrow if super::theme::is_rat() => (&TAIL, (0, 0)),
            Pointer::Arrow => (&ARROW, (0, 0)),
            Pointer::Text => (&BEAM, (3, 8)),
            Pointer::Horizontal => (&STRAIGHT, (8, 4)),
            Pointer::Vertical => (&STRAIGHT, (4, 8)),
            Pointer::Falling | Pointer::Rising => (&DIAGONAL, (7, 7)),
        };
        for (row, line) in rows.iter().enumerate() {
            for (column, &c) in line.iter().enumerate() {
                if c == b' ' {
                    continue;
                }
                let (column, row) = (column as i32, row as i32);
                let (dx, dy) = match picture {
                    Pointer::Vertical => (row, column),
                    Pointer::Rising => (14 - column, row),
                    _ => (column, row),
                };
                self.pixel(x - hot.0 + dx, y - hot.1 + dy, if c == b'#' { BLACK } else { fill });
            }
        }
    }
}
