//! The code of a floating point exception (both word sizes use it).

/// The code of a floating point exception, from the exceptions that happened and are not masked (the bits are the same
/// in both units), in the order Windows looks at them. It calls a denormal operand invalid.
pub fn floating_point_code(happened: u32) -> u32 {
    const INVALID: u32 = 0xC000_0090;
    match happened.trailing_zeros() {
        0 | 1 => INVALID,
        2 => 0xC000_008E, // divide by zero
        3 => 0xC000_0091, // overflow
        4 => 0xC000_0093, // underflow
        5 => 0xC000_008F, // inexact
        _ => INVALID,
    }
}
