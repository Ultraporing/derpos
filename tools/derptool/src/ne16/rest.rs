//! Test programs of `LoadResource`, the `_lopen` family, accelerators and modeless dialogs.

use super::dialogs::{Push, answer, command, is};
use super::resources::{self, ACCELERATORS, DIALOG, NAMED, RCDATA};
use super::{Program, Target};

use Push::{Arg, Far, Mem, Text, Word};

const KERNEL: u16 = 1;

/// Ctrl+O is command 101, F6 command 103, F5 command 102.
fn accelerators() -> Vec<u8> {
    vec![0x09, b'O', 0, 101, 0, 0x01, 0x75, 0, 103, 0, 0x81, 0x74, 0, 102, 0]
}

impl Program {
    fn room_for(&mut self, length: usize) -> u16 {
        let at = self.data.len() as u16;
        self.data.resize(self.data.len() + length, 0);
        at
    }

    /// Stores DX:AX at this place of the data segment.
    fn store_far(&mut self, at: u16) {
        self.store_ax(at);
        self.word(&[0x89, 0x16], at + 2);
    }

    /// Prints the string at the far pointer kept at `pointer`.
    fn say_far(&mut self, buffer: u16, format: u16, pointer: u16) {
        self.wsprintf(buffer, format, &[Far(pointer)]);
        self.say(buffer);
    }
}

/// `ZNERSC.EXE`: `FindResource`, `LoadResource` and `LockResource` of data of a numbered and of a named type, KERNEL's
/// file functions and `LoadAccelerators`, with handles and places that are not there; exit code 8.
pub fn loaded() -> Vec<u8> {
    let mut p = Program { data: vec![0; 16], ..Program::default() };
    p.resources = vec![
        (RCDATA, 3, b"rcdata says hi\0".to_vec()),
        (NAMED, 4, b"named type too\0".to_vec()),
        (ACCELERATORS, 9, accelerators()),
    ];
    let line = p.text("%s|\n");
    let (kind, number) = (p.text("zdata"), p.text("#4"));
    let (file, missing, written) = (p.text("ZNEL.TXT"), p.text("ZNENONE.TXT"), p.text("XFILE"));
    let buffer = p.room_for(80);
    let read = p.room_for(32);
    let (found, block, pointer) = (p.room_for(2), p.room_for(2), p.room_for(4));
    let handle = p.room_for(2);

    // FindResource(1, MAKEINTRESOURCE(3), RT_RCDATA)
    p.invoke(KERNEL, 60, &[Word(1), Word(0), Word(3), Word(0), Word(RCDATA)]);
    p.store_ax(found);
    p.put(&[0x09, 0xC0]);
    p.fail_if_zero();
    p.invoke(KERNEL, 65, &[Word(1), Mem(found)]);
    p.expect(16);
    p.invoke(KERNEL, 61, &[Word(1), Mem(found)]);
    p.store_ax(block);
    // a second load gives the same block
    p.invoke(KERNEL, 61, &[Word(1), Mem(found)]);
    p.word(&[0x3B, 0x06], block); // cmp ax, [block]
    p.jne_fail();
    p.invoke(KERNEL, 62, &[Mem(block)]);
    p.store_far(pointer);
    p.say_far(buffer, line, pointer);
    p.invoke(KERNEL, 63, &[Mem(block)]);
    p.expect(0);
    p.invoke(KERNEL, 62, &[Mem(block)]);
    p.expect(0);
    // freed: it is loaded anew
    p.invoke(KERNEL, 61, &[Word(1), Mem(found)]);
    p.store_ax(block);
    p.invoke(KERNEL, 62, &[Mem(block)]);
    p.store_far(pointer);
    p.say_far(buffer, line, pointer);
    // GlobalFree of the block, and the block of another load in its place, do not confuse it
    p.invoke(KERNEL, 17, &[Mem(block)]);
    p.expect(0);
    p.invoke(KERNEL, 15, &[Word(0), Word(0), Word(32)]);
    p.invoke(KERNEL, 60, &[Word(1), Text(number), Text(kind)]);
    p.store_ax(found);
    p.invoke(KERNEL, 61, &[Word(1), Mem(found)]);
    p.store_ax(block);
    p.invoke(KERNEL, 62, &[Mem(block)]);
    p.store_far(pointer);
    p.say_far(buffer, line, pointer);
    // what is not there
    p.invoke(KERNEL, 60, &[Word(1), Word(0), Word(77), Word(0), Word(RCDATA)]);
    p.expect(0);
    for bad in [0, 0x1234, 0x3003, 0xFFFF] {
        p.invoke(KERNEL, 61, &[Word(1), Word(bad)]);
        p.expect(0);
        p.invoke(KERNEL, 65, &[Word(1), Word(bad)]);
        p.expect(0);
        p.invoke(KERNEL, 62, &[Word(bad)]);
        p.expect(0);
    }
    // _lcreat, _lwrite, _lclose, _lopen, _llseek, _lread
    p.invoke(KERNEL, 83, &[Text(file), Word(0)]);
    p.store_ax(handle);
    p.invoke(KERNEL, 86, &[Mem(handle), Text(written), Word(5)]);
    p.expect(5);
    p.invoke(KERNEL, 81, &[Mem(handle)]);
    p.expect(0);
    p.invoke(KERNEL, 85, &[Text(file), Word(0)]);
    p.store_ax(handle);
    p.invoke(KERNEL, 84, &[Mem(handle), Word(0), Word(1), Word(0)]);
    p.expect(1);
    p.invoke(KERNEL, 82, &[Mem(handle), Text(read), Word(16)]);
    p.expect(4);
    p.wsprintf(buffer, line, &[Text(read)]);
    p.say(buffer);
    // into the code segment, past the end of the data segment, from a bad origin
    p.invoke(KERNEL, 84, &[Mem(handle), Word(0), Word(0), Word(0)]);
    p.word(&[0xFF, 0x36], handle);
    p.put(&[0x0E, 0x6A, 0x00]); // push cs; push 0
    p.word(&[0x68], 4);
    p.call(Target::Import(KERNEL, 82));
    p.expect(0xFFFF);
    p.invoke(KERNEL, 82, &[Mem(handle), Text(0xFFF0), Word(0xFFFF)]);
    p.expect(0xFFFF);
    p.invoke(KERNEL, 84, &[Mem(handle), Word(0), Word(0), Word(7)]);
    p.expect(0xFFFF);
    p.invoke(KERNEL, 81, &[Mem(handle)]);
    p.expect(0);
    p.invoke(KERNEL, 81, &[Mem(handle)]);
    p.expect(0xFFFF);
    p.invoke(KERNEL, 85, &[Text(missing), Word(0)]);
    p.expect(0xFFFF);
    p.word(&[0xBA], file); // mov dx, file
    p.put(&[0xB4, 0x41, 0xCD, 0x21]); // delete it
    // LoadAccelerators, and no key is held
    p.api(177, &[Word(1), Word(0), Word(9)]);
    p.put(&[0x09, 0xC0]);
    p.fail_if_zero();
    p.api(177, &[Word(1), Word(0), Word(8)]);
    p.expect(0);
    p.api(106, &[Word(0x11)]);
    p.expect(0);
    p.debug("loaded ok\n");
    p.exit(8);
    p.file(false)
}

/// `ZNEMDL.EXE`: a window with a modeless dialog, served by `IsDialogMessage`, and accelerators. The dialog is sent
/// `WM_CLOSE`, which it does not handle: it gets `IDCANCEL`. OK destroys it. Then Ctrl+O makes it again, this time
/// served by `SendMessage` and `DispatchMessage`. F6 is the accelerator of a grayed menu item and does nothing. F5 moves
/// the window; its `WM_SIZE` makes a third dialog and destroys the window, which takes the dialog along; exit code 9.
pub fn modeless() -> Vec<u8> {
    let mut p = Program { data: vec![0; 16], ..Program::default() };
    let (tab, button) = (0x5001_0000u32, 0x80u8);
    let template = resources::dialog(
        "modeless",
        (100, 50),
        &[([8, 8, 80, 12], 201, tab | 0x0080_0000, 0x81, ""), ([20, 28, 50, 14], 1, tab | 1, button, "OK")],
    );
    p.resources = vec![(DIALOG, 5, template), (ACCELERATORS, 9, accelerators())];
    let (class_name, title) = (p.text("ZNEMDL"), p.text("A 16 bit modeless dialog"));
    let began = p.text("win16: modeless init %u\n");
    let entered = p.text("win16: modeless ok %s\n");
    let (class, message) = (p.room_for(26), p.room_for(18));
    let (buffer, name) = (p.room_for(80), p.room_for(32));
    let (main, dialog, first) = (p.room_for(2), p.room_for(2), p.room_for(2));
    let (table, second) = (p.room_for(2), p.room_for(2));
    let (menu, item) = (p.room_for(2), p.text("grayed"));
    let armed = p.room_for(2);
    let (moved, sized) = (p.text("win16: moved\n"), p.text("win16: sized\n"));

    p.put(&[0x31, 0xED, 0x55]); // xor bp, bp; push bp
    p.call(Target::Import(KERNEL, 91)); // InitTask
    p.api(5, &[Word(1)]);
    p.word(&[0x66, 0xC7, 0x06], class + 2);
    p.fixes.push((p.code.len() as u16, Target::Entry(1)));
    p.put(&[0xFF; 4]);
    p.word(&[0xC7, 0x06], class + 16);
    p.put(&[6, 0]);
    p.word(&[0xC7, 0x06], class + 22);
    p.put(&class_name.to_le_bytes());
    p.word(&[0x8C, 0x1E], class + 24);
    p.api(57, &[Text(class)]);
    let window = [Word(0x10CF), Word(0), Word(100), Word(80), Word(360), Word(220), Word(0), Word(0), Word(1)];
    let mut pushes = vec![Text(class_name), Text(title)];
    pushes.extend(window);
    pushes.extend([Word(0), Word(0)]);
    p.api(41, &pushes);
    p.store_ax(main);
    p.api(177, &[Word(1), Word(0), Word(9)]);
    p.store_ax(table);
    // PM_NOREMOVE leaves the message in the queue
    p.api(110, &[Mem(main), Word(0x0400), Word(7), Word(0), Word(0)]);
    for remove in [0, 1] {
        p.word(&[0xC7, 0x06], message + 2);
        p.put(&[0, 0]);
        p.api(109, &[Text(message), Mem(main), Word(0), Word(0), Word(remove)]);
        p.expect(1);
        p.word(&[0xA1], message + 2);
        p.expect(0x0400);
    }
    // a menu whose item 103 is grayed
    p.api(151, &[]);
    p.store_ax(menu);
    p.api(411, &[Mem(menu), Word(1), Word(103), Text(item)]);
    p.api(158, &[Mem(main), Mem(menu)]);
    // CreateDialogParam(1, MAKEINTRESOURCE(5), main, procedure, 1)
    let create = |p: &mut Program, parameter: u16| -> usize {
        p.put(&[0x6A, 0x01, 0x6A, 0x00, 0x6A, 0x05]);
        p.word(&[0xFF, 0x36], main);
        p.put(&[0x0E, 0x68]); // push cs; push offset
        let at = p.code.len();
        p.put(&[0, 0, 0x6A, 0x00]);
        p.word(&[0x68], parameter);
        p.call(Target::Import(2, 241));
        at
    };
    let procedure_at = create(&mut p, 1);
    p.store_ax(dialog);
    p.store_ax(first);
    let again = p.code.len();
    p.api(108, &[Text(message), Word(0), Word(0), Word(0)]);
    p.put(&[0x09, 0xC0]);
    let done = p.jump(0x84);
    let back = |p: &mut Program| {
        let back = (again as isize - (p.code.len() as isize + 3)) as u16;
        p.word(&[0xE9], back);
    };
    for (ordinal, pushes) in [(90, vec![Mem(dialog), Text(message)]), (178, vec![Mem(main), Mem(table), Text(message)])]
    {
        p.api(ordinal, &pushes);
        p.put(&[0x09, 0xC0]);
        let not_taken = p.jump(0x84);
        back(&mut p);
        p.land(not_taken);
    }
    p.api(113, &[Text(message)]);
    p.api(114, &[Text(message)]);
    back(&mut p);
    p.land(done);
    p.word(&[0xA1], message + 4);
    p.put(&[0xB4, 0x4C, 0xCD, 0x21]);

    // the window's procedure(window [bp+14], message [bp+12], wparam [bp+10], lparam [bp+6])
    p.entries.push(p.code.len() as u16);
    p.put(&[0x55, 0x89, 0xE5, 0x56]);
    let next = is(&mut p, 0x0111); // WM_COMMAND
    let not_open = command(&mut p, 101);
    p.api(106, &[Word(0x11)]); // GetKeyState(VK_CONTROL)
    p.expect(0xFF80);
    p.debug("win16: accelerator ctrl+o\n");
    p.word(&[0xFF, 0x06], second);
    let second_at = create(&mut p, 2);
    // the handle of the destroyed dialog is used again
    p.word(&[0x3B, 0x06], first); // cmp ax, [first]
    p.jne_fail();
    p.api(111, &[Mem(first), Word(0x0010), Word(0), Word(0), Word(0)]); // SendMessage(WM_CLOSE)
    answer(&mut p, 0);
    p.land(not_open);
    let not_move = command(&mut p, 102);
    p.api(56, &[Arg(14), Word(30), Word(40), Word(300), Word(160), Word(1)]); // MoveWindow
    p.expect(1);
    p.debug("win16: accelerator f5\n");
    p.word(&[0xFF, 0x06], armed);
    answer(&mut p, 0);
    p.land(not_move);
    let not_grayed = command(&mut p, 103);
    p.api(6, &[Word(1)]); // PostQuitMessage: a grayed item gives no command
    p.land(not_grayed);
    answer(&mut p, 0);
    p.land(next);
    let next = is(&mut p, 0x0003); // WM_MOVE
    p.say(moved);
    answer(&mut p, 0);
    p.land(next);
    let next = is(&mut p, 0x0005); // WM_SIZE, the one of MoveWindow: the menu has sent one before
    p.word(&[0x83, 0x3E], armed);
    p.put(&[0]);
    let early = p.jump(0x84);
    p.say(sized);
    let third_at = create(&mut p, 3);
    p.api(53, &[Arg(14)]); // DestroyWindow
    p.expect(1);
    p.land(early);
    answer(&mut p, 0);
    p.land(next);
    let next = is(&mut p, 0x0002); // WM_DESTROY
    p.debug("win16: main destroyed\n");
    p.api(6, &[Word(9)]);
    answer(&mut p, 0);
    p.land(next);
    for at in [14, 12, 10, 8, 6] {
        p.put(&[0xFF, 0x76, at]);
    }
    p.call(Target::Import(2, 107));
    p.put(&[0x5E, 0x5D, 0xCA, 10, 0]);

    let procedure = p.code.len() as u16;
    for at in [procedure_at, second_at, third_at] {
        p.code[at..at + 2].copy_from_slice(&procedure.to_le_bytes());
    }
    p.put(&[0x55, 0x89, 0xE5, 0x56]);
    let next = is(&mut p, 0x0110); // WM_INITDIALOG
    p.wsprintf(buffer, began, &[Arg(6)]);
    p.say(buffer);
    p.put(&[0x83, 0x7E, 6, 1]); // cmp word [bp+6], 1
    let later = p.jump(0x85);
    p.api(110, &[Arg(14), Word(0x0010), Word(0), Word(0), Word(0)]);
    p.land(later);
    answer(&mut p, 1);
    p.land(next);
    let next = is(&mut p, 0x0111);
    let not_cancel = command(&mut p, 2);
    p.debug("win16: modeless cancel\n");
    p.word(&[0x83, 0x3E], second); // cmp word [second], 0
    p.put(&[0]);
    let stays = p.jump(0x84);
    // the second dialog: cancelled by SendMessage, then by a posted WM_CLOSE, then destroyed
    p.word(&[0xFF, 0x06], second);
    p.word(&[0x83, 0x3E], second);
    p.put(&[2]);
    let posted = p.jump(0x85);
    p.api(110, &[Arg(14), Word(0x0010), Word(0), Word(0), Word(0)]);
    answer(&mut p, 1);
    p.land(posted);
    p.api(53, &[Arg(14)]);
    p.debug("win16: second closed\n");
    p.land(stays);
    answer(&mut p, 1);
    p.land(not_cancel);
    let not_ok = command(&mut p, 1);
    p.api(93, &[Arg(14), Word(201), Text(name), Word(32)]);
    p.wsprintf(buffer, entered, &[Text(name)]);
    p.say(buffer);
    p.word(&[0xC7, 0x06], dialog);
    p.put(&[0, 0]);
    p.api(53, &[Arg(14)]);
    p.debug("win16: modeless destroyed\n");
    answer(&mut p, 1);
    p.land(not_ok);
    answer(&mut p, 0);
    p.land(next);
    let next = is(&mut p, 0x0002); // WM_DESTROY
    p.debug("win16: dialog destroyed\n");
    answer(&mut p, 0);
    p.land(next);
    answer(&mut p, 0);
    p.file(false)
}
