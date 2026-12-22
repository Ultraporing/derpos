//! `MessageBox`: three boxes, each answered by the user; the answers are printed. The same code runs on Windows.

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn MessageBoxW(owner: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
}

fn ask(number: u32, text: &str, kind: u32) {
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let answer = unsafe { MessageBoxW(0, wide(text).as_ptr(), wide("DerpOS asks").as_ptr(), kind) };
    println!("msgbox: {number} answered {answer}");
}

pub fn run() {
    // Yes, No, Cancel with No as the default button
    ask(1, "first question\npress Enter", 3 | 0x100);
    ask(2, "second question, press Escape", 1);
    ask(3, "third question", 4);
}
