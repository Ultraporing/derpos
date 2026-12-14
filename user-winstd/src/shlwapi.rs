//! `hello-winstd shlwapi [dll]`: the path and string functions of `shlwapi.dll`. The functions are looked up by
//! name, so that on Windows the same checks also run against DerpOS's own `shlwapi.dll` (give its path).

use std::ffi::{CString, c_char, c_void};

unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *const c_void;
}

struct Dll(*mut c_void);

impl Dll {
    /// The function `name` as the function pointer type `F`.
    fn get<F: Copy>(&self, name: &str) -> F {
        let text = CString::new(name).unwrap();
        let address = unsafe { GetProcAddress(self.0, text.as_ptr()) };
        assert!(!address.is_null(), "{name} is missing");
        assert_eq!(size_of::<F>(), size_of::<*const c_void>());
        unsafe { std::mem::transmute_copy(&address) }
    }
}

fn wide(text: &str) -> [u16; 260] {
    let mut buffer = [0u16; 260];
    for (to, unit) in buffer.iter_mut().zip(text.encode_utf16()) {
        *to = unit;
    }
    buffer
}

fn narrow(text: &str) -> [u8; 260] {
    let mut buffer = [0u8; 260];
    buffer[..text.len()].copy_from_slice(text.as_bytes());
    buffer
}

fn text(buffer: &[u16]) -> String {
    String::from_utf16_lossy(&buffer[..buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len())])
}

fn text_a(buffer: &[u8]) -> String {
    String::from_utf8_lossy(&buffer[..buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len())]).into_owned()
}

/// A returned pointer as an offset into `buffer`, "-" for null.
fn at<T>(pointer: *const T, buffer: &[T]) -> String {
    if pointer.is_null() {
        String::from("-")
    } else {
        ((pointer as usize - buffer.as_ptr() as usize) / size_of::<T>()).to_string()
    }
}

const PATHS: &[&str] = &[
    "",
    "a",
    "a.txt",
    ".x",
    "a.b.c",
    "a b.c d",
    "dir\\a.b\\file",
    "dir\\",
    "a\\b\\",
    "C:",
    "C:\\",
    "C:a.txt",
    "C:\\dir",
    "C:\\dir\\",
    "C:\\dir\\sub\\file.tar.gz",
    "\\",
    "\\dir",
    "\\\\",
    "\\\\srv",
    "\\\\srv\\share",
    "\\\\srv\\share\\x",
    "a/b.c",
    "..",
    ".",
    "C:\\a\\.\\b\\..\\c",
    "C:\\..\\..",
    "a\\..",
    "..\\a",
    "a\\.\\.\\b",
    "C:\\a\\b\\..\\..\\",
    "\\\\srv\\share\\..\\..",
    "*.",
    "a\\*.",
    "http://x/y",
    "file:///c:/x",
    "  a  ",
    "\"C:\\a b\\c.exe\" /x",
    "C:\\a.exe -v \"q r\"",
    "1:\\",
];

type Edit = unsafe extern "system" fn(*mut u16) -> isize;
type EditA = unsafe extern "system" fn(*mut u8) -> isize;
type Test = unsafe extern "system" fn(*const u16) -> i32;
type Find = unsafe extern "system" fn(*const u16) -> *const u16;

/// The functions that change one path in place: the result text and, for the BOOL ones, whether they returned 0.
fn edits(dll: &Dll) {
    for (name, returns) in [
        ("PathRemoveFileSpec", 1),
        ("PathRemoveExtension", 0),
        ("PathStripPath", 0),
        ("PathStripToRoot", 1),
        ("PathRemoveBlanks", 0),
        ("PathUnquoteSpaces", 0),
        ("PathQuoteSpaces", 1),
        ("PathRemoveArgs", 0),
        ("PathAddBackslash", 0),
        ("PathRemoveBackslash", 0),
    ] {
        let w: Edit = dll.get(&format!("{name}W"));
        let a: EditA = dll.get(&format!("{name}A"));
        for path in PATHS {
            let (mut buffer, mut bytes) = (wide(path), narrow(path));
            let (result, result_a) = unsafe { (w(buffer.as_mut_ptr()), a(bytes.as_mut_ptr())) };
            let same = text(&buffer) == text_a(&bytes);
            let flag = if returns == 1 { ((result as i32 != 0) as u8).to_string() } else { String::new() };
            let _ = result_a;
            println!("{name} [{path}] {flag} [{}]{}", text(&buffer), if same { "" } else { " A differs" });
        }
    }
}

fn questions(dll: &Dll) {
    for name in [
        "PathIsRelativeW",
        "PathIsRootW",
        "PathIsUNCW",
        "PathIsFileSpecW",
        "PathIsURLW",
        "PathIsNetworkPathW",
        "PathGetDriveNumberW",
    ] {
        let f: Test = dll.get(name);
        let answers: Vec<String> = PATHS.iter().map(|p| unsafe { f(wide(p).as_ptr()) }.to_string()).collect();
        println!("{name} {}", answers.join(" "));
    }
    for name in ["PathFindFileNameW", "PathFindExtensionW", "PathSkipRootW", "PathGetArgsW", "PathFindNextComponentW"] {
        let f: Find = dll.get(name);
        let answers: Vec<String> = PATHS
            .iter()
            .map(|p| {
                let buffer = wide(p);
                at(unsafe { f(buffer.as_ptr()) }, &buffer)
            })
            .collect();
        println!("{name} {}", answers.join(" "));
    }
}

fn joins(dll: &Dll) {
    type Combine = unsafe extern "system" fn(*mut u16, *const u16, *const u16) -> *const u16;
    type Append = unsafe extern "system" fn(*mut u16, *const u16) -> i32;
    type Canonical = unsafe extern "system" fn(*mut u16, *const u16) -> i32;
    let combine: Combine = dll.get("PathCombineW");
    let append: Append = dll.get("PathAppendW");
    let canonical: Canonical = dll.get("PathCanonicalizeW");
    for path in PATHS {
        let mut out = wide("?");
        let ok = unsafe { canonical(out.as_mut_ptr(), wide(path).as_ptr()) } != 0;
        println!("PathCanonicalize [{path}] {} [{}]", ok as u8, text(&out));
    }
    let left = ["", "C:", "C:\\", "C:\\dir", "C:\\dir\\", "dir", "\\\\srv\\share", "C:\\a\\b"];
    let right = ["", "f", "\\f", "..\\f", "D:\\g", "\\\\x\\y", ".", "c\\..\\d\\"];
    for l in left {
        for r in right {
            let mut out = wide("?");
            let made = !unsafe { combine(out.as_mut_ptr(), wide(l).as_ptr(), wide(r).as_ptr()) }.is_null();
            let mut buffer = wide(l);
            let ok = unsafe { append(buffer.as_mut_ptr(), wide(r).as_ptr()) } != 0;
            println!("join [{l}] [{r}] {} [{}] {} [{}]", made as u8, text(&out), ok as u8, text(&buffer));
        }
    }
    type Extend = unsafe extern "system" fn(*mut u16, *const u16) -> i32;
    let rename: Extend = dll.get("PathRenameExtensionW");
    let add: Extend = dll.get("PathAddExtensionW");
    for path in ["", "a", "a.b", "C:\\x.y\\z", "a.b.c"] {
        let (mut renamed, mut added) = (wide(path), wide(path));
        let r = unsafe { rename(renamed.as_mut_ptr(), wide(".new").as_ptr()) };
        let a = unsafe { add(added.as_mut_ptr(), wide(".new").as_ptr()) };
        println!("extension [{path}] {r} [{}] {a} [{}]", text(&renamed), text(&added));
    }
    let matches: unsafe extern "system" fn(*const u16, *const u16) -> i32 = dll.get("PathMatchSpecW");
    for spec in ["*", "*.*", "*.txt", "a?.TXT", "*.doc;*.txt", "*.doc; a*", "a.", "", "*a*b*"] {
        let files = ["a.txt", "A1.TXT", "readme", "x\\ab.doc", "xaxxbx"];
        let answers: Vec<String> =
            files.iter().map(|f| unsafe { matches(wide(f).as_ptr(), wide(spec).as_ptr()) }.to_string()).collect();
        println!("match [{spec}] {}", answers.join(" "));
    }
    let same: unsafe extern "system" fn(*const u16, *const u16) -> i32 = dll.get("PathIsSameRootW");
    for (l, r) in [("C:\\a", "c:\\b"), ("C:\\a", "D:\\a"), ("a", "a"), ("\\\\s\\h\\1", "\\\\s\\h\\2")] {
        println!("same root [{l}] [{r}] {}", unsafe { same(wide(l).as_ptr(), wide(r).as_ptr()) });
    }
}

fn strings(dll: &Dll) {
    type Char = unsafe extern "system" fn(*const u16, u16) -> *const u16;
    type CharR = unsafe extern "system" fn(*const u16, *const u16, u16) -> *const u16;
    type Sub = unsafe extern "system" fn(*const u16, *const u16) -> *const u16;
    type Number = unsafe extern "system" fn(*const u16, *const u16) -> i32;
    type Counted = unsafe extern "system" fn(*const u16, *const u16, i32) -> i32;
    let hay = "Abc abc ABC.x,y";
    let buffer = wide(hay);
    for name in ["StrChrW", "StrChrIW"] {
        let f: Char = dll.get(name);
        let answers = ['a', 'A', 'x', 'z'].map(|c| at(unsafe { f(buffer.as_ptr(), c as u16) }, &buffer));
        println!("{name} {}", answers.join(" "));
    }
    let last: CharR = dll.get("StrRChrW");
    let answers = ['a', 'A', 'z'].map(|c| at(unsafe { last(buffer.as_ptr(), std::ptr::null(), c as u16) }, &buffer));
    println!("StrRChrW {}", answers.join(" "));
    for name in ["StrStrW", "StrStrIW", "StrPBrkW"] {
        let f: Sub = dll.get(name);
        let answers =
            ["abc", "ABC", "", "zz", ",.", "c a"].map(|n| at(unsafe { f(buffer.as_ptr(), wide(n).as_ptr()) }, &buffer));
        println!("{name} {}", answers.join(" "));
    }
    for name in ["StrSpnW", "StrCSpnW", "StrCSpnIW"] {
        let f: Number = dll.get(name);
        let answers = ["Abc", "a", "", "X."].map(|n| unsafe { f(buffer.as_ptr(), wide(n).as_ptr()) }.to_string());
        println!("{name} {}", answers.join(" "));
    }
    let pairs = [("a", "a"), ("a", "b"), ("b", "a"), ("a", "A"), ("abc", "ab"), ("", "a"), ("File2", "file10")];
    for name in ["StrCmpW", "StrCmpIW", "StrCmpCW", "StrCmpICW", "StrCmpLogicalW"] {
        let f: Number = dll.get(name);
        let answers = pairs.map(|(l, r)| unsafe { f(wide(l).as_ptr(), wide(r).as_ptr()) }.signum().to_string());
        println!("{name} {}", answers.join(" "));
    }
    for name in ["StrCmpNW", "StrCmpNIW"] {
        let f: Counted = dll.get(name);
        let answers = pairs.map(|(l, r)| unsafe { f(wide(l).as_ptr(), wide(r).as_ptr(), 2) }.signum().to_string());
        println!("{name} {}", answers.join(" "));
    }
}

fn copies(dll: &Dll) {
    type Copy = unsafe extern "system" fn(*mut u16, *const u16) -> *mut u16;
    type Bounded = unsafe extern "system" fn(*mut u16, *const u16, i32) -> *mut u16;
    let mut out = wide("");
    let copy: Copy = dll.get("StrCpyW");
    let cat: Copy = dll.get("StrCatW");
    let copy_n: Bounded = dll.get("StrCpyNW");
    let cat_buffer: Bounded = dll.get("StrCatBuffW");
    unsafe {
        copy(out.as_mut_ptr(), wide("hello").as_ptr());
        cat(out.as_mut_ptr(), wide(" world").as_ptr());
    }
    println!("StrCpy StrCat [{}]", text(&out));
    for limit in [0, 1, 4, 20] {
        let (mut copied, mut joined) = (wide("####"), wide("ab"));
        unsafe {
            copy_n(copied.as_mut_ptr(), wide("123456").as_ptr(), limit);
            cat_buffer(joined.as_mut_ptr(), wide("cdefgh").as_ptr(), limit);
        }
        println!("limit {limit}: [{}] [{}]", text(&copied), text(&joined));
    }
    let trim: unsafe extern "system" fn(*mut u16, *const u16) -> i32 = dll.get("StrTrimW");
    for (value, chars) in [("  x y  ", " "), ("xxaxx", "x"), ("abc", "z"), ("", " "), ("aaa", "a")] {
        let mut buffer = wide(value);
        let changed = unsafe { trim(buffer.as_mut_ptr(), wide(chars).as_ptr()) };
        println!("StrTrim [{value}] [{chars}] {changed} [{}]", text(&buffer));
    }
    let number: Test = dll.get("StrToIntW");
    let extended: unsafe extern "system" fn(*const u16, u32, *mut i32) -> i32 = dll.get("StrToIntExW");
    for value in ["", "0", "42abc", "-7", "+9", "  12", "0x1F", "x1", "-", "99999999999"] {
        let plain = unsafe { number(wide(value).as_ptr()) };
        let mut results = [(0, -1), (0, -1)];
        for (flags, result) in results.iter_mut().enumerate() {
            result.0 = unsafe { extended(wide(value).as_ptr(), flags as u32, &mut result.1) };
        }
        println!("StrToInt [{value}] {plain} {results:?}");
    }
}

fn files(dll: &Dll) {
    let exists: Test = dll.get("PathFileExistsW");
    let folder: Test = dll.get("PathIsDirectoryW");
    for path in ["shl.tmp", "shl.dir", "shl.none"] {
        match path {
            "shl.tmp" => std::fs::write(path, "x").unwrap(),
            "shl.dir" => drop(std::fs::create_dir(path)),
            _ => {}
        }
        let w = wide(path);
        let (found, is_folder) = unsafe { (exists(w.as_ptr()), folder(w.as_ptr())) };
        println!("file [{path}] {} {}", (found != 0) as u8, (is_folder != 0) as u8);
    }
    let _ = std::fs::remove_file("shl.tmp");
    let _ = std::fs::remove_dir("shl.dir");
}

pub fn run(dll: Option<String>) {
    let name = CString::new(dll.unwrap_or_else(|| String::from("shlwapi.dll"))).unwrap();
    let module = unsafe { LoadLibraryA(name.as_ptr()) };
    assert!(!module.is_null(), "shlwapi does not load");
    let dll = Dll(module);
    edits(&dll);
    questions(&dll);
    joins(&dll);
    strings(&dll);
    copies(&dll);
    files(&dll);
    println!("shlwapi done");
}
