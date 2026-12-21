//! `__C_specific_handler`: the language handler of C code with `__try`, `__except` and `__finally`. The unwind
//! information of such a function names it and holds a table of scopes: a range of the function, the filter or
//! termination handler and the place an `__except` block continues at.

use super::context::Context;
use super::dispatch::{Dispatcher, EXCEPTION_TARGET_UNWIND, EXCEPTION_UNWINDING, Record, unwind};
use super::image::Image;

const EXIT_UNWIND: u32 = super::dispatch::EXCEPTION_EXIT_UNWIND;
const SCOPE: u64 = 16;
/// The table lives in the image, whose size bounds it; this bounds the work for a table of damaged counts.
const SCOPE_LIMIT: u32 = 1 << 16;
const EXECUTE_HANDLER: u32 = 1;

#[repr(C)]
struct Pointers {
    record: *mut Record,
    context: *mut Context,
}

type Filter = unsafe extern "system" fn(*const Pointers, u64) -> i32;
type Termination = unsafe extern "system" fn(u8, u64);

/// The scope `index` of the table: begin, end, handler and jump target, all RVAs; None past the table.
fn scope(image: &Image, table: u64, index: u32) -> Option<[u32; 4]> {
    let at = table.checked_sub(image.base)? + 4 + u64::from(index) * SCOPE;
    let mut entry = [0; 4];
    for (i, field) in entry.iter_mut().enumerate() {
        *field = image.dword(at + i as u64 * 4)?;
    }
    Some(entry)
}

pub unsafe extern "system" fn c_specific_handler(
    record: *mut Record,
    frame: u64,
    context: *mut Context,
    dispatch: *mut Dispatcher,
) -> i32 {
    const CONTINUE_EXECUTION: i32 = 0;
    const CONTINUE_SEARCH: i32 = 1;
    let (record_ref, dispatch_ref) = unsafe { (&*record, &mut *dispatch) };
    let Some(image) = Image::at(dispatch_ref.image_base) else { return CONTINUE_SEARCH };
    let table = dispatch_ref.handler_data;
    let Some(count) = table.checked_sub(image.base).and_then(|rva| image.dword(rva)) else { return CONTINUE_SEARCH };
    let count = count.min(SCOPE_LIMIT);
    let relative = dispatch_ref.control_pc.wrapping_sub(image.base);
    let unwinding = record_ref.flags & (EXCEPTION_UNWINDING | EXIT_UNWIND) != 0;
    let mut index = dispatch_ref.scope;
    while index < count {
        let Some([begin, end, handler, jump]) = scope(&image, table, index) else { break };
        index += 1;
        if !(u64::from(begin)..u64::from(end)).contains(&relative) {
            continue;
        }
        let target = dispatch_ref.target_ip.wrapping_sub(image.base);
        if unwinding {
            let at_target = record_ref.flags & EXCEPTION_TARGET_UNWIND != 0;
            if jump != 0 {
                // the __except block this unwind goes to ends it
                if at_target && target == u64::from(jump) {
                    return CONTINUE_SEARCH;
                }
                continue;
            }
            if at_target && (u64::from(begin)..u64::from(end)).contains(&target) {
                return CONTINUE_SEARCH;
            }
            dispatch_ref.scope = index;
            if image.contains(u64::from(handler), 1) {
                let run: Termination = unsafe { core::mem::transmute(image.base + u64::from(handler)) };
                unsafe { run(1, frame) };
            }
        } else if jump != 0 {
            let verdict = if handler == EXECUTE_HANDLER {
                1
            } else if image.contains(u64::from(handler), 1) {
                let pointers = Pointers { record, context };
                let filter: Filter = unsafe { core::mem::transmute(image.base + u64::from(handler)) };
                unsafe { filter(&pointers, frame) }
            } else {
                0
            };
            if verdict < 0 {
                return CONTINUE_EXECUTION;
            }
            if verdict > 0 {
                // the exception is handled: unwind from where it happened to the __except block
                unwind(frame, image.base + u64::from(jump), record, 0, context);
            }
        }
    }
    CONTINUE_SEARCH
}
