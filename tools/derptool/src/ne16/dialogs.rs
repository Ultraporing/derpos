//! Test programs of resources, `wsprintf`, menus, controls and modal dialogs.

use super::resources::{self, DIALOG, MENU, STRING};
use super::{Program, Target};

const KERNEL: u16 = 1;
const USER: u16 = 2;

/// Ids of the dialog's controls.
const NAME: u16 = 201;
const CHECK: u16 = 202;
const LIST: u16 = 203;

impl Program {
    /// Code that pushes values and calls a USER function.
    pub(super) fn api(&mut self, ordinal: u16, pushes: &[Push]) {
        self.invoke(USER, ordinal, pushes);
    }

    /// Code that pushes values and calls a function of a module (from 1).
    pub(super) fn invoke(&mut self, module: u16, ordinal: u16, pushes: &[Push]) {
        for push in pushes {
            match *push {
                Push::Word(value) => self.word(&[0x68], value),
                Push::Text(at) => self.push_far(at),
                Push::Mem(at) => self.word(&[0xFF, 0x36], at),
                Push::Arg(at) => self.put(&[0xFF, 0x76, at]),
                Push::Far(at) => {
                    self.word(&[0xFF, 0x36], at + 2);
                    self.word(&[0xFF, 0x36], at);
                }
            }
        }
        self.call(Target::Import(module, ordinal));
    }

    /// `wsprintf` (`cdecl`): the arguments from the last to the first, then the format and the buffer.
    pub(super) fn wsprintf(&mut self, buffer: u16, format: u16, arguments: &[Push]) {
        let mut size = 8u8;
        let mut pushes = Vec::new();
        for push in arguments.iter().rev() {
            size += if matches!(push, Push::Text(_) | Push::Far(_)) { 4 } else { 2 };
            pushes.push(*push);
        }
        pushes.extend([Push::Text(format), Push::Text(buffer)]);
        self.api(420, &pushes);
        self.put(&[0x83, 0xC4, size]); // add sp
    }

    /// A forward jump that is always taken; `land` sets its distance.
    pub(super) fn jump_always(&mut self) -> usize {
        self.put(&[0xE9, 0, 0]);
        self.code.len() - 2
    }

    /// Leaves with exit code 1 if the flags say zero.
    pub(super) fn fail_if_zero(&mut self) {
        self.put(&[0x0F, 0x84]);
        self.fails.push(self.code.len());
        self.put(&[0; 2]);
    }

    pub(super) fn say(&mut self, buffer: u16) {
        self.push_far(buffer);
        self.call(Target::Import(KERNEL, 115));
    }
}

#[derive(Clone, Copy)]
pub(super) enum Push {
    Word(u16),
    /// A far pointer to this place of the data segment.
    Text(u16),
    /// The word at this place of the data segment.
    Mem(u16),
    /// The word at this place above BP.
    Arg(u8),
    /// The far pointer kept at this place of the data segment.
    Far(u16),
}

use Push::{Arg, Far, Mem, Text, Word};

fn program_with_resources() -> Program {
    let mut p = Program { data: vec![0; 16], ..Program::default() };
    p.resources = vec![(MENU, 1, resources::menu()), (STRING, 2, resources::strings())];
    p
}

/// `ZNEFMT.EXE`: `wsprintf`, `wvsprintf`, `LoadString` and a menu from the resources, without the desktop; exit code 6.
pub fn formats() -> Vec<u8> {
    let mut p = program_with_resources();
    let format = p.text("%d %u %ld %lX %c [%-4s] [%05d] %% %s.");
    let ab = p.text("ab");
    let null = p.text("");
    let short = p.text("%u+%u");
    let by_number = p.text("#1");
    let buffer = p.data.len() as u16;
    p.data.resize(p.data.len() + 80, 0);
    let array = p.data.len() as u16;
    p.data.extend_from_slice(&[3, 0, 4, 0]);
    let (menu, popup) = (p.data.len() as u16, p.data.len() as u16 + 2);
    p.data.resize(p.data.len() + 4, 0);
    // -2, 65535, -100000, DEADBEEF, 'z', "ab", -7, ""
    let arguments =
        [Word(0xFFFE), Word(0xFFFF), Word(0x7960), Word(0xFFFE), Word(0xBEEF), Word(0xDEAD), Word(b'z' as u16)];
    let mut all = arguments.to_vec();
    all.extend([Text(ab), Word(0xFFF9), Text(null)]);
    p.wsprintf(buffer, format, &all);
    p.expect("-2 65535 -100000 DEADBEEF z [ab  ] [-0007] % .".len() as u16);
    p.say(buffer);
    p.debug("|\n");
    p.api(421, &[Text(buffer), Text(short), Text(array)]);
    p.expect(3);
    p.say(buffer);
    p.debug("|\n");
    // "%.4s" of a block of four bytes without a NUL reads no further
    let four = p.data.len() as u16;
    p.data.extend_from_slice(b"%.4s\0");
    let block = p.data.len() as u16;
    p.data.resize(p.data.len() + 4, 0);
    for value in [0, 0, 4] {
        p.word(&[0x68], value);
    }
    p.call(Target::Import(KERNEL, 15)); // GlobalAlloc
    p.put(&[0x50]); // push ax
    p.call(Target::Import(KERNEL, 18)); // GlobalLock
    p.store_ax(block);
    p.word(&[0x89, 0x16], block + 2); // mov [block + 2], dx
    p.put(&[0x8E, 0xC2, 0x26, 0x66, 0xC7, 0x06, 0x00, 0x00]); // mov es, dx; mov dword es:[0], "abcd"
    p.put(b"abcd");
    p.wsprintf(buffer, four, &[Far(block)]);
    p.expect(4);
    p.say(buffer);
    p.debug("|\n");
    // LoadString: all of it, cut to the buffer, and one that is not there
    p.api(176, &[Word(1), Word(17), Text(buffer), Word(64)]);
    p.expect(7);
    p.say(buffer);
    p.debug("|");
    p.api(176, &[Word(1), Word(17), Text(buffer), Word(4)]);
    p.expect(3);
    p.say(buffer);
    p.debug("|\n");
    p.api(176, &[Word(1), Word(99), Text(buffer), Word(64)]);
    p.expect(0);
    // LoadMenu by "#1"; the popup has two items, checking and destroying work
    p.api(150, &[Word(1), Text(by_number)]);
    p.store_ax(menu);
    p.api(263, &[Mem(menu)]);
    p.expect(1);
    p.api(159, &[Mem(menu), Word(0)]);
    p.store_ax(popup);
    p.api(263, &[Mem(popup)]);
    p.expect(2);
    p.api(264, &[Mem(popup), Word(1)]);
    p.expect(102);
    p.api(154, &[Mem(popup), Word(101), Word(8)]);
    p.expect(0);
    p.api(154, &[Mem(popup), Word(101), Word(0)]);
    p.expect(8);
    p.api(152, &[Mem(menu)]);
    p.expect(1);
    p.api(263, &[Mem(popup)]);
    p.expect(0xFFFF);
    // DeleteMenu destroys the item's popup with it
    p.api(150, &[Word(1), Text(by_number)]);
    p.store_ax(menu);
    p.api(159, &[Mem(menu), Word(0)]);
    p.store_ax(popup);
    p.api(413, &[Mem(menu), Word(0), Word(0x400)]);
    p.expect(1);
    p.api(263, &[Mem(popup)]);
    p.expect(0xFFFF);
    // a dialog needs the desktop
    p.api(87, &[Word(1), Word(0), Word(5), Word(0), Word(0), Word(0)]);
    p.expect(0xFFFF);
    p.debug("resources ok\n");
    p.exit(6);
    p.file(false)
}

/// `ZNERES.EXE`: more resources of a kind that is not used than are kept, a string table that lies beyond the file and
/// more menus than are kept. It runs: the good ones before the limit are there, the others are not; exit code 6.
pub fn damaged_resources() -> Vec<u8> {
    const ICON: u16 = 3;
    let mut p = Program { data: vec![0; 16], ..Program::default() };
    p.resources = (0..300).map(|n| (ICON, n, vec![0])).collect();
    p.resources.push((MENU, 1, resources::menu()));
    let damaged = p.resources.len();
    p.resources.push((STRING, 3, resources::strings()));
    p.resources.push((STRING, 2, resources::strings()));
    p.resources.extend((100..1200).map(|n| (MENU, n, resources::menu())));
    let buffer = p.data.len() as u16;
    p.data.resize(p.data.len() + 16, 0);
    let (first, last) = (p.data.len() as u16, p.data.len() as u16 + 3);
    p.data.extend_from_slice(b"#1\0#1199\0");
    p.api(176, &[Word(1), Word(17), Text(buffer), Word(16)]);
    p.expect(7);
    p.api(176, &[Word(1), Word(33), Text(buffer), Word(16)]);
    p.expect(0);
    p.api(150, &[Word(1), Text(first)]);
    p.put(&[0x09, 0xC0]); // or ax, ax
    p.fail_if_zero();
    p.api(150, &[Word(1), Text(last)]);
    p.expect(0);
    p.debug("bad resources left out\n");
    p.exit(6);
    let mut file = p.file(false);
    // the place of the damaged table's data: the NE header is at 40h
    let table = 0x40 + u16::from_le_bytes([file[0x64], file[0x65]]) as usize;
    let record = resources::record(table, damaged);
    file[record..record + 2].copy_from_slice(&[0xFF, 0xFF]);
    file
}

/// `ZNECODE.EXE`: `wsprintf` into the code segment ends the program.
pub fn code_write() -> Vec<u8> {
    let mut p = Program { data: vec![0; 16], ..Program::default() };
    let format = p.text("x");
    p.debug("about to try\n");
    p.push_far(format);
    p.put(&[0x0E, 0x6A, 0x00]); // push cs; push 0
    p.call(Target::Import(USER, 420));
    p.debug("NOT STOPPED\n");
    p.exit(0);
    p.file(false)
}

/// Jumps to the next message unless `[bp+12]` is this one; returns the place to `land`.
pub(super) fn is(p: &mut Program, message: u16) -> usize {
    p.put(&[0x81, 0x7E, 12]); // cmp word [bp+12], message
    p.put(&message.to_le_bytes());
    p.jump(0x85) // jne
}

/// The same for the command id in `[bp+10]`.
pub(super) fn command(p: &mut Program, id: u16) -> usize {
    p.put(&[0x81, 0x7E, 10]);
    p.put(&id.to_le_bytes());
    p.jump(0x85)
}

/// Returns `value` from a window or dialog procedure.
pub(super) fn answer(p: &mut Program, value: u16) {
    p.word(&[0xB8], value);
    p.put(&[0x31, 0xD2, 0x5E, 0x5D, 0xCA, 10, 0]); // xor dx, dx; pop si; pop bp; retf 10
}

/// `ZNEDLG.EXE`: a window with a menu from its resources and a button; "Open dialog" or the button open a dialog with a
/// label, an edit field, a check box, a list and two buttons. Exit code 7 once "Exit" is chosen.
pub fn dialog() -> Vec<u8> {
    let mut p = program_with_resources();
    let (tab, button) = (0x5001_0000u32, 0x80u8);
    let long = "x".repeat(1500);
    let template = resources::dialog(
        "16 bit dialog",
        (170, 90),
        &[
            ([8, 8, 40, 10], 200, 0x5000_0000, 0x82, "?"),
            ([50, 6, 100, 12], NAME, tab | 0x0080_0000, 0x81, ""),
            ([8, 24, 90, 12], CHECK, tab | 3, button, "&Check me"),
            ([100, 24, 60, 40], LIST, tab, 0x83, ""),
            ([20, 70, 50, 14], 1, tab | 1, button, "OK"),
            ([90, 70, 50, 14], 2, tab, button, "Cancel"),
            // outside the dialog: only its length is asked for
            ([0, 200, 10, 10], 204, 0x5000_0000, 0x82, &long),
        ],
    );
    p.resources.push((DIALOG, 5, template));
    p.resources.push((DIALOG, 6, vec![0x40, 0, 0xC8, 0x80, 200]));
    let nested = resources::dialog("nested", (80, 40), &[([15, 15, 50, 14], 3, tab | 1, button, "Close")]);
    p.resources.push((DIALOG, 7, nested));
    let (class_name, title) = (p.text("ZNEDLG"), p.text("A 16 bit menu"));
    let button_class = p.text("BUTTON");
    let button_text = p.text("Dialog");
    let (label, one, two) = (p.text("Name:"), p.text("first"), p.text("second"));
    let opened = p.text("win16: dialog open %u\n");
    let pressed = p.text("win16: button %u\n");
    let typed = p.text("win16: ok name=%s check=%u list=%u\n");
    let returned = p.text("win16: dialog returned %d\n");
    let kept = p.text("win16: text %u\n");
    let inner = p.text("win16: nested returned %d\n");
    let room = |p: &mut Program, length: usize| {
        let at = p.data.len() as u16;
        p.data.resize(p.data.len() + length, 0);
        at
    };
    let (class, message) = (room(&mut p, 26), room(&mut p, 18));
    let (buffer, name) = (room(&mut p, 80), room(&mut p, 32));
    let (instance, checked, chosen) = (room(&mut p, 2), room(&mut p, 2), room(&mut p, 2));
    let (main, once, paints, bar) = (room(&mut p, 2), room(&mut p, 2), room(&mut p, 2), room(&mut p, 2));

    p.put(&[0x31, 0xED, 0x55]); // xor bp, bp; push bp
    p.call(Target::Import(KERNEL, 91)); // InitTask
    p.word(&[0x89, 0x3E], instance);
    p.put(&[0x06, 0x53, 0x83, 0xC4, 0x04]); // push es; push bx; add sp, 4
    p.api(5, &[Mem(instance)]);
    // WNDCLASS with the menu of resource 1
    p.word(&[0x66, 0xC7, 0x06], class + 2);
    p.fixes.push((p.code.len() as u16, Target::Entry(1)));
    p.put(&[0xFF; 4]);
    p.word(&[0xC7, 0x06], class + 16);
    p.put(&[6, 0]);
    p.word(&[0xC7, 0x06], class + 18); // lpszMenuName: MAKEINTRESOURCE(1)
    p.put(&[1, 0]);
    p.word(&[0xC7, 0x06], class + 22);
    p.put(&class_name.to_le_bytes());
    p.word(&[0x8C, 0x1E], class + 24);
    p.api(57, &[Text(class)]);
    let window = [Word(0x10CF), Word(0), Word(100), Word(80), Word(360), Word(220), Word(0), Word(0), Mem(instance)];
    let mut pushes = vec![Text(class_name), Text(title)];
    pushes.extend(window);
    pushes.extend([Word(0), Word(0)]);
    p.api(41, &pushes);
    p.put(&[0x89, 0xC6]); // mov si, ax
    p.store_ax(main);
    // the button: a child of the class BUTTON with the id 103 at (20, 20)
    p.push_far(button_class);
    p.push_far(button_text);
    p.put(&[0x66, 0x68, 0x00, 0x00, 0x01, 0x50]); // push dword WS_CHILD | WS_VISIBLE | WS_TABSTOP
    for value in [20u16, 20, 100, 30] {
        p.word(&[0x68], value);
    }
    p.put(&[0x56]); // push si
    p.word(&[0x68], 103);
    p.word(&[0xFF, 0x36], instance);
    p.put(&[0x6A, 0x00, 0x6A, 0x00]);
    p.call(Target::Import(USER, 41));
    let again = p.code.len();
    p.api(108, &[Text(message), Word(0), Word(0), Word(0)]);
    p.put(&[0x09, 0xC0]);
    let done = p.jump(0x84);
    p.api(113, &[Text(message)]);
    p.api(114, &[Text(message)]);
    let back = (again as isize - (p.code.len() as isize + 3)) as u16;
    p.word(&[0xE9], back);
    p.land(done);
    p.word(&[0xA1], message + 4);
    p.put(&[0xB4, 0x4C, 0xCD, 0x21]);

    // procedure(window [bp+14], message [bp+12], wparam [bp+10], lparam [bp+6])
    p.entries.push(p.code.len() as u16);
    p.put(&[0x55, 0x89, 0xE5, 0x56]);
    let next = is(&mut p, 0x0111); // WM_COMMAND
    let not_button = command(&mut p, 103);
    p.wsprintf(buffer, pressed, &[Arg(10)]);
    p.say(buffer);
    let open = p.jump_always();
    p.land(not_button);
    let not_open = command(&mut p, 101);
    p.land(open);
    // a damaged template is refused first
    p.api(87, &[Mem(instance), Word(0), Word(6), Arg(14), Word(0), Word(0)]);
    p.store_ax(checked);
    p.wsprintf(buffer, returned, &[Mem(checked)]);
    p.say(buffer);
    // DialogBoxParam(instance, MAKEINTRESOURCE(5), window, procedure, 1234h)
    p.word(&[0xFF, 0x36], instance);
    p.put(&[0x6A, 0x00, 0x6A, 0x05]);
    p.put(&[0xFF, 0x76, 14, 0x0E]); // push the window; push cs
    p.put(&[0x68]);
    let procedure_at = p.code.len();
    p.put(&[0, 0, 0x6A, 0x00]); // offset; push 0 (high word of the parameter)
    p.word(&[0x68], 0x1234);
    p.call(Target::Import(USER, 239));
    p.store_ax(checked);
    p.wsprintf(buffer, returned, &[Mem(checked)]);
    p.say(buffer);
    answer(&mut p, 0);
    p.land(not_open);
    let not_exit = command(&mut p, 102);
    // the window's menu goes with it
    p.api(157, &[Arg(14)]); // GetMenu
    p.store_ax(bar);
    p.api(53, &[Arg(14)]);
    p.api(263, &[Mem(bar)]);
    p.put(&[0x3D, 0xFF, 0xFF]); // cmp ax, -1
    let kept_menu = p.jump(0x85);
    p.debug("win16: menu destroyed\n");
    p.land(kept_menu);
    answer(&mut p, 0);
    p.land(not_exit);
    answer(&mut p, 0);
    p.land(next);
    // WM_CLOSE is refused: it must not end the dialog that is open
    let next = is(&mut p, 0x0010);
    p.debug("win16: close refused\n");
    answer(&mut p, 0);
    p.land(next);
    let next = is(&mut p, 0x0002); // WM_DESTROY
    p.api(6, &[Word(7)]);
    answer(&mut p, 0);
    p.land(next);
    for at in [14, 12, 10, 8, 6] {
        p.put(&[0xFF, 0x76, at]);
    }
    p.call(Target::Import(USER, 107));
    p.put(&[0x5E, 0x5D, 0xCA, 10, 0]);

    let dialog_procedure = p.code.len() as u16;
    p.code[procedure_at..procedure_at + 2].copy_from_slice(&dialog_procedure.to_le_bytes());
    p.put(&[0x55, 0x89, 0xE5, 0x56]);
    let next = is(&mut p, 0x000F); // WM_PAINT
    p.word(&[0xFF, 0x06], paints); // inc word [paints]
    answer(&mut p, 0);
    p.land(next);
    let next = is(&mut p, 0x0110); // WM_INITDIALOG
    // the nested dialog (parameter 1) has nothing to set up
    p.put(&[0x83, 0x7E, 6, 1]); // cmp word [bp+6], 1
    let main_dialog = p.jump(0x85);
    answer(&mut p, 1);
    p.land(main_dialog);
    p.api(101, &[Arg(14), Word(204), Word(0x0E), Word(0), Word(0), Word(0)]);
    p.store_ax(chosen);
    p.wsprintf(buffer, kept, &[Mem(chosen)]);
    p.say(buffer);
    // the first time: a WM_CLOSE for the main window, and a dialog opened from here
    p.word(&[0x83, 0x3E], once); // cmp word [once], 0
    p.put(&[0]);
    let again = p.jump(0x85);
    p.word(&[0xFF, 0x06], once);
    p.api(110, &[Mem(main), Word(0x0010), Word(0), Word(0), Word(0)]); // PostMessage
    p.word(&[0xFF, 0x36], instance);
    p.put(&[0x6A, 0x00, 0x6A, 0x07]);
    p.put(&[0xFF, 0x76, 14, 0x0E, 0x68]); // push the window; push cs; push offset
    p.put(&dialog_procedure.to_le_bytes());
    p.put(&[0x6A, 0x00, 0x6A, 0x01]);
    p.call(Target::Import(USER, 239));
    p.store_ax(chosen);
    p.wsprintf(buffer, inner, &[Mem(chosen)]);
    p.say(buffer);
    p.land(again);
    p.api(92, &[Arg(14), Word(200), Text(label)]);
    for text in [one, two] {
        p.api(101, &[Arg(14), Word(LIST), Word(0x401), Word(0), Text(text)]);
    }
    p.api(101, &[Arg(14), Word(LIST), Word(0x407), Word(1), Word(0), Word(0)]);
    p.wsprintf(buffer, opened, &[Arg(6)]);
    p.say(buffer);
    answer(&mut p, 1);
    p.land(next);
    let next = is(&mut p, 0x0111);
    let not_close = command(&mut p, 3);
    // a paint that stays due would have reached a procedure thousands of times by now
    p.word(&[0x83, 0x3E], paints);
    p.put(&[16]);
    let spinning = p.jump(0x83); // jae
    p.debug("win16: calm\n");
    p.land(spinning);
    p.api(88, &[Arg(14), Word(5)]);
    answer(&mut p, 1);
    p.land(not_close);
    let not_ok = command(&mut p, 1);
    p.api(93, &[Arg(14), Word(NAME), Text(name), Word(32)]);
    p.api(98, &[Arg(14), Word(CHECK)]);
    p.store_ax(checked);
    p.api(101, &[Arg(14), Word(LIST), Word(0x409), Word(0), Word(0), Word(0)]);
    p.store_ax(chosen);
    p.wsprintf(buffer, typed, &[Text(name), Mem(checked), Mem(chosen)]);
    p.say(buffer);
    p.api(88, &[Arg(14), Word(42)]);
    answer(&mut p, 1);
    p.land(not_ok);
    let not_cancel = command(&mut p, 2);
    p.api(88, &[Arg(14), Word(9)]);
    answer(&mut p, 1);
    p.land(not_cancel);
    answer(&mut p, 0);
    p.land(next);
    answer(&mut p, 0);
    p.file(false)
}
