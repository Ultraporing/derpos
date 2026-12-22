//! The exception object: which `catch` blocks take it, its copy for the block, and its end.

use super::super::dispatch::Record;
use super::super::image::Image;
use super::catch::guarded;
use super::tables::Handler;
use super::{CXX_EXCEPTION, MAGIC};

/// How many types an object can be caught as, and how long the name of a type may be.
const TYPE_LIMIT: u32 = 1 << 12;
const NAME_LIMIT: u64 = 1 << 14;

// adjectives of a handler, and attributes of a throw (the first three are the same)
const QUALIFIERS: u32 = 1 | 2 | 4; // const, volatile, unaligned
const REFERENCE: u32 = 8;

// properties of a type the object can be caught as
const SIMPLE: u32 = 1;
const ONLY_BY_REFERENCE: u32 = 2;
const VIRTUAL_BASE: u32 = 4;

/// What a C++ exception carries: the object, and the description of it in the module that threw it.
pub struct Thrown {
    pub object: u64,
    info: u64,
    image: Image,
}

/// CatchableType: the object seen as one of the types it can be caught as.
#[derive(Clone, Copy)]
pub struct View {
    properties: u32,
    kind: u32,
    /// Where the part of this type lies in the object: distance, and for a virtual base where its table is.
    distance: i32,
    table: i32,
    in_table: u32,
    size: u32,
    copy: u32,
}

/// Is it an exception of `_CxxThrowException` with an object?
pub fn is_cxx(record: &Record) -> bool {
    record.code == CXX_EXCEPTION && record.count >= 4 && MAGIC.contains(&record.information[0])
}

impl Thrown {
    pub fn of(record: &Record) -> Option<Thrown> {
        let [_, object, info, base, ..] = record.information;
        if !is_cxx(record) || object == 0 {
            return None;
        }
        Some(Thrown { object, info: info.checked_sub(base)?, image: Image::at(base)? })
    }

    fn word(&self, index: u64) -> Option<u32> {
        self.image.dword(self.info + index * 4)
    }

    fn view(&self, at: u64) -> Option<View> {
        let word = |n: u64| self.image.dword(at + n * 4);
        Some(View {
            properties: word(0)?,
            kind: word(1)?,
            distance: word(2)? as i32,
            table: word(3)? as i32,
            in_table: word(4)?,
            size: word(5)?,
            copy: word(6)?,
        })
    }

    /// The type of the object that the handler (of a function in `image`) takes, if it takes it.
    pub fn matching(&self, image: &Image, handler: &Handler) -> Option<View> {
        let list = u64::from(self.word(3)?);
        let count = self.image.dword(list)?.min(TYPE_LIMIT);
        let everything = handler.kind == 0 || image.byte(u64::from(handler.kind) + 16)? == 0;
        let thrown_as = self.word(0)? & QUALIFIERS;
        (0..count).find_map(|i| {
            let view = self.view(u64::from(self.image.dword(list + 4 + u64::from(i) * 4)?))?;
            let taken = everything
                || self.same_type(view.kind, image, handler.kind)
                    && (view.properties & ONLY_BY_REFERENCE == 0 || handler.adjectives & REFERENCE != 0)
                    && thrown_as & !handler.adjectives == 0;
            taken.then_some(view)
        })
    }

    /// Two type descriptors name the same type: they are one, or their names (behind two pointers) are equal.
    fn same_type(&self, own: u32, image: &Image, other: u32) -> bool {
        if image.base == self.image.base && own == other {
            return true;
        }
        let letter = |image: &Image, kind: u32, i: u64| image.byte(u64::from(kind) + 16 + i);
        for i in 0..NAME_LIMIT {
            match (letter(&self.image, own, i), letter(image, other, i)) {
                (Some(a), Some(b)) if a == b && a == 0 => return true,
                (Some(a), Some(b)) if a == b => {}
                _ => return false,
            }
        }
        false
    }

    /// Puts the object into the variable of the `catch` block: a reference, or a copy.
    pub fn store(&self, view: &View, handler: &Handler, frame: u64) {
        if handler.kind == 0 || handler.object == 0 {
            return;
        }
        let to = frame + u64::from(handler.object);
        if handler.adjectives & REFERENCE != 0 {
            unsafe { (to as *mut u64).write_unaligned(view.part(self.object)) };
        } else if view.properties & SIMPLE != 0 {
            unsafe { copy(to, self.object, view.size) };
            // a pointer to a class may be caught as a pointer to a part of it
            let pointer = to as *mut u64;
            if view.size == 8 && unsafe { pointer.read_unaligned() } != 0 {
                unsafe { pointer.write_unaligned(view.part(pointer.read_unaligned())) };
            }
        } else if view.copy == 0 {
            unsafe { copy(to, view.part(self.object), view.size) };
        } else {
            // the last argument says that the constructor makes the virtual bases, too
            let constructor = self.image.base + u64::from(view.copy);
            let whole = u64::from(view.properties & VIRTUAL_BASE != 0);
            unsafe { guarded(constructor, to, view.part(self.object), whole) };
        }
    }

    /// Runs the destructor of the object.
    pub fn destroy(&self) {
        if let Some(code) = self.word(1).filter(|code| *code != 0) {
            unsafe { guarded(self.image.base + u64::from(code), self.object, 0, 0) };
        }
    }
}

unsafe fn copy(to: u64, from: u64, size: u32) {
    unsafe { core::ptr::copy_nonoverlapping(from as *const u8, to as *mut u8, size as usize) }
}

impl View {
    /// The address of the part of this type in an object.
    fn part(&self, object: u64) -> u64 {
        let direct = object.wrapping_add_signed(i64::from(self.distance));
        if self.table < 0 {
            return direct;
        }
        // a virtual base: the object points to a table that says how far away it is
        let anchor = object.wrapping_add_signed(i64::from(self.table));
        let away = unsafe {
            let table = (anchor as *const u64).read_unaligned();
            (table.wrapping_add(u64::from(self.in_table)) as *const i32).read_unaligned()
        };
        direct.wrapping_add_signed(i64::from(self.table) + i64::from(away))
    }
}
