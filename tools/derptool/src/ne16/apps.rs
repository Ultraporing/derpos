//! Test programs that start as compiled Windows programs do: `InitTask`, `WaitEvent`, `InitApp`. One uses the
//! command line, DOS files and the memory API, one is a window with a message loop.

use super::{Program, SPINS, Target};

const KERNEL: u16 = 1;
const USER: u16 = 2;
const GDI: u16 = 3;

const JE: u8 = 0x84;
const JNE: u8 = 0x85;
const JC: u8 = 0x82;
const JNC: u8 = 0x83;

impl Program {
    /// A program as a compiler lays it out: the first 16 bytes of the data segment are left to Windows, which keeps the
    /// bounds of the stack there.
    fn compiled() -> Program {
        Program { data: vec![0; 16], ..Program::default() }
    }

    fn kernel(&mut self, ordinal: u16) {
        self.call(Target::Import(KERNEL, ordinal));
    }

    fn user(&mut self, ordinal: u16) {
        self.call(Target::Import(USER, ordinal));
    }

    fn gdi(&mut self, ordinal: u16) {
        self.call(Target::Import(GDI, ordinal));
    }

    pub(super) fn push(&mut self, value: u16) {
        self.word(&[0x68], value);
    }

    fn push_at(&mut self, address: u16) {
        self.word(&[0xFF, 0x36], address);
    }

    pub(super) fn store_ax(&mut self, address: u16) {
        self.word(&[0xA3], address);
    }

    /// Room in the data segment.
    fn room(&mut self, length: usize) -> u16 {
        let at = self.data.len() as u16;
        self.data.resize(self.data.len() + length, 0);
        at
    }

    /// A conditional jump forward; `land` sets its distance.
    pub(super) fn jump(&mut self, condition: u8) -> usize {
        self.put(&[0x0F, condition, 0, 0]);
        self.code.len() - 2
    }

    pub(super) fn land(&mut self, at: usize) {
        let distance = (self.code.len() - (at + 2)) as u16;
        self.code[at..at + 2].copy_from_slice(&distance.to_le_bytes());
    }

    /// Leaves with exit code 1 if the condition holds.
    fn fail_if(&mut self, condition: u8) {
        self.put(&[0x0F, condition]);
        self.fails.push(self.code.len());
        self.put(&[0; 2]);
    }

    fn expect_not_zero(&mut self) {
        self.put(&[0x09, 0xC0]); // or ax, ax
        self.fail_if(JE);
    }

    /// The start-up code of a C compiler's Windows programs; returns where the instance handle is stored.
    fn start(&mut self) -> u16 {
        let instance = self.room(2);
        self.put(&[0x31, 0xED, 0x55]); // xor bp, bp; push bp
        self.kernel(91); // InitTask
        self.expect_not_zero();
        self.word(&[0x89, 0x3E], instance); // mov [instance], di
        self.put(&[0x06, 0x53]); // push es; push bx: the command line
        self.push(0);
        self.kernel(30); // WaitEvent
        self.push_at(instance);
        self.user(5); // InitApp
        self.expect_not_zero();
        instance
    }

    /// `int 21h` with AH set and, unless `carry` is expected, a check that it succeeded.
    fn dos(&mut self, ax: u16, fails: bool) {
        self.word(&[0xB8], ax);
        self.put(&[0xCD, 0x21]);
        self.fail_if(if fails { JNC } else { JC });
    }
}

/// `ZNECRT.EXE alpha beta`: the command line and the PSP, a file written, read and removed, global and local memory,
/// functions imported by name; exit code 5.
pub fn startup() -> Vec<u8> {
    let mut p = Program::compiled();
    let file = p.text("ZNEOUT.TXT");
    let content = p.text("sixteen bits");
    let buffer = p.room(32);
    let (handle, block) = (p.room(2), p.room(2));
    p.start();
    // the start-up code left es:bx of the command line on the stack
    p.call(Target::Name(KERNEL, "OUTPUTDEBUGSTRING"));
    p.debug("|\n");
    p.dos(0x6200, false); // get PSP
    p.put(&[0x8E, 0xC3]); // mov es, bx
    p.put(&[0x26, 0x80, 0x3E, 0x80, 0x00, 10]); // cmp byte es:[80h], 10
    p.fail_if(JNE);

    p.word(&[0xBA], file); // mov dx, file
    p.put(&[0x31, 0xC9]); // xor cx, cx
    p.dos(0x3C00, false); // create
    p.store_ax(handle);
    p.word(&[0x89, 0xC3, 0xB9], 12); // mov bx, ax; mov cx, 12
    p.word(&[0xBA], content);
    p.dos(0x4000, false); // write
    p.expect(12);
    // writing nothing sets the length: to 20 and back to 12
    for (at, length) in [(20, 20), (12, 12)] {
        p.put(&[0x31, 0xC9]); // xor cx, cx
        p.word(&[0xBA], at);
        p.dos(0x4200, false);
        p.dos(0x4000, false);
        p.put(&[0x31, 0xD2]); // xor dx, dx
        p.dos(0x4202, false);
        p.expect(length);
    }
    p.dos(0x3E00, false); // close
    p.word(&[0xBA], file);
    p.dos(0x3D00, false); // open for reading
    p.put(&[0x89, 0xC3]); // mov bx, ax
    p.put(&[0x31, 0xC9, 0x31, 0xD2]); // xor cx, cx; xor dx, dx
    p.dos(0x4202, false); // the length
    p.expect(12);
    p.put(&[0x31, 0xD2]);
    p.dos(0x4200, false); // back to the start
    p.word(&[0xB9], 31);
    p.word(&[0xBA], buffer);
    p.dos(0x3F00, false); // read
    p.expect(12);
    p.dos(0x3E00, false);
    p.push_far(buffer);
    p.kernel(90); // lstrlen
    p.expect(12);
    p.push_far(buffer);
    p.kernel(115);
    p.debug(" read back\n");
    p.word(&[0xBA], file);
    p.dos(0x4100, false); // delete
    p.word(&[0xBA], file);
    p.dos(0x3D00, true); // which is gone

    // GlobalAlloc(GHND, 2000h), GlobalLock, GlobalSize, GlobalReAlloc keeps the bytes, GlobalFree
    for value in [0x42, 0, 0x2000] {
        p.push(value);
    }
    p.kernel(15);
    p.expect_not_zero();
    p.store_ax(block);
    p.push_at(block);
    p.kernel(18); // GlobalLock
    p.put(&[0x8E, 0xC2]); // mov es, dx
    p.put(&[0x26, 0xC7, 0x06, 0xFE, 0x1F, 0x34, 0x12]); // mov word es:[1FFEh], 1234h
    p.push_at(block);
    p.kernel(20); // GlobalSize
    p.expect(0x2000);
    p.push_at(block);
    for value in [0, 0x3000, 0] {
        p.push(value);
    }
    p.kernel(16); // GlobalReAlloc
    p.expect_not_zero();
    p.push_at(block);
    p.kernel(18);
    p.put(&[0x8E, 0xC2]);
    p.put(&[0x26, 0x81, 0x3E, 0xFE, 0x1F, 0x34, 0x12]); // cmp word es:[1FFEh], 1234h
    p.fail_if(JNE);
    p.put(&[0x26, 0xC6, 0x06, 0xFF, 0x2F, 1]); // mov byte es:[2FFFh], 1
    // with the stack in the block it is not freed: the kernel returns to that selector
    p.put(&[0x8C, 0xD6, 0x89, 0xE7, 0x8E, 0xD2]); // mov si, ss; mov di, sp; mov ss, dx
    p.word(&[0xBC], 0x1000); // mov sp, 1000h
    p.push_at(block);
    p.kernel(17);
    p.word(&[0x3B, 0x06], block); // cmp ax, [block]
    p.fail_if(JNE);
    p.put(&[0x8E, 0xD6, 0x89, 0xFC]); // mov ss, si; mov sp, di
    p.push_at(block);
    p.kernel(17); // GlobalFree
    p.expect(0);

    // LocalAlloc(LMEM_ZEROINIT, 100), LocalSize, LocalFree
    p.push(0x40);
    p.push(100);
    p.kernel(5);
    p.expect_not_zero();
    p.put(&[0x89, 0xC6, 0xC6, 0x04, 7]); // mov si, ax; mov byte [si], 7
    p.put(&[0x56]); // push si
    p.kernel(10); // LocalSize
    p.expect(100);
    p.put(&[0x56]);
    p.kernel(7); // LocalFree
    p.expect(0);
    p.debug("memory works\n");
    p.exit(5);
    p.file(false)
}

/// `ZNEUAF.EXE`: keeps the selector of a freed block in ES over timer interrupts, then reads through it.
pub fn use_after_free() -> Vec<u8> {
    let mut p = Program::default();
    let block = p.room(2);
    for value in [0x42, 0, 64] {
        p.push(value);
    }
    p.kernel(15);
    p.expect_not_zero();
    p.store_ax(block);
    p.push_at(block);
    p.kernel(18);
    p.put(&[0x8E, 0xC2]); // mov es, dx
    p.push_at(block);
    p.kernel(17);
    p.debug("about to try\n");
    p.put(&[0x66, 0xB9]); // mov ecx, SPINS
    p.put(&SPINS.to_le_bytes());
    p.put(&[0x66, 0x49, 0x75, 0xFC]); // dec ecx; jnz
    p.put(&[0x26, 0xA0, 0x00, 0x00]); // mov al, es:[0]
    p.debug("NOT STOPPED\n");
    p.exit(0);
    p.file(false)
}

/// `ZNEWIN.EXE`: registers a class, makes a window, paints text and a filled rectangle, reports keys and clicks and
/// ends with exit code 7 once `q` has destroyed the window.
pub fn window() -> Vec<u8> {
    let mut p = Program::compiled();
    let (class_name, title) = (p.text("ZNECLASS"), p.text("A 16 bit window"));
    let greeting = "hello from a 16 bit window";
    let text = p.text(greeting);
    let (class, message, paint) = (p.room(26), p.room(18), p.room(32));
    let rectangle = p.data.len() as u16;
    for side in [10u16, 40, 200, 90] {
        p.data.extend_from_slice(&side.to_le_bytes());
    }
    let instance = p.start();
    p.put(&[0x83, 0xC4, 0x04]); // add sp, 4: the command line
    // WNDCLASS: the procedure is named through the entry table, as in a movable segment
    p.word(&[0x66, 0xC7, 0x06], class + 2); // mov dword [class + 2], procedure
    p.fixes.push((p.code.len() as u16, Target::Entry(1)));
    p.put(&[0xFF; 4]);
    p.word(&[0xA1], instance);
    p.store_ax(class + 10);
    p.word(&[0xC7, 0x06], class + 16); // hbrBackground: COLOR_WINDOW + 1
    p.put(&[6, 0]);
    p.word(&[0xC7, 0x06], class + 22);
    p.put(&class_name.to_le_bytes());
    p.word(&[0x8C, 0x1E], class + 24); // mov [class + 24], ds
    p.push_far(class);
    p.user(57); // RegisterClass
    p.expect_not_zero();
    p.push_far(class_name);
    p.push_far(title);
    // WS_OVERLAPPEDWINDOW | WS_VISIBLE, x, y, width, height, parent, menu
    for value in [0x10CF, 0, 100, 80, 320, 200, 0, 0] {
        p.push(value);
    }
    p.push_at(instance);
    p.push(0);
    p.push(0);
    p.user(41); // CreateWindow
    p.expect_not_zero();
    p.put(&[0x89, 0xC6]); // mov si, ax
    p.put(&[0x56]);
    p.push(1);
    p.user(42); // ShowWindow
    p.put(&[0x56]);
    p.user(124); // UpdateWindow
    let again = p.code.len();
    p.push_far(message);
    for _ in 0..3 {
        p.push(0);
    }
    p.user(108); // GetMessage
    p.put(&[0x09, 0xC0]);
    let done = p.jump(JE);
    p.push_far(message);
    p.user(113); // TranslateMessage
    p.push_far(message);
    p.user(114); // DispatchMessage
    let back = (again as isize - (p.code.len() as isize + 3)) as u16;
    p.word(&[0xE9], back);
    p.land(done);
    p.word(&[0xA1], message + 4); // wParam of WM_QUIT: the exit code
    p.put(&[0xB4, 0x4C, 0xCD, 0x21]);

    // procedure(window [bp+14], message [bp+12], wparam [bp+10], lparam [bp+6])
    p.entries.push(p.code.len() as u16);
    p.put(&[0x55, 0x89, 0xE5, 0x56]); // push bp; mov bp, sp; push si
    let mut ends = Vec::new();
    let is = |p: &mut Program, value: u16| {
        p.put(&[0x81, 0x7E, 12]); // cmp word [bp+12], value
        p.put(&value.to_le_bytes());
        p.jump(JNE)
    };
    let leave = |p: &mut Program, ends: &mut Vec<usize>| {
        p.put(&[0x31, 0xC0, 0x31, 0xD2, 0xE9, 0, 0]); // xor ax, ax; xor dx, dx; jmp end
        ends.push(p.code.len() - 2);
    };

    let next = is(&mut p, 0x0001); // WM_CREATE
    p.debug("win16: created\n");
    leave(&mut p, &mut ends);
    p.land(next);

    let next = is(&mut p, 0x000F); // WM_PAINT
    p.put(&[0xFF, 0x76, 14]); // push the window
    p.push_far(paint);
    p.user(39); // BeginPaint
    p.put(&[0x89, 0xC6]); // mov si, ax: the device context
    p.put(&[0x56]);
    p.push(0);
    p.push(0x00FF);
    p.gdi(9); // SetTextColor: red
    p.put(&[0x56]);
    p.push(10);
    p.push(10);
    p.push_far(text);
    p.push(greeting.len() as u16);
    p.gdi(33); // TextOut
    p.expect_not_zero();
    p.push(0);
    p.push(0xFF00);
    p.gdi(66); // CreateSolidBrush: green
    p.put(&[0x89, 0xC2, 0x56]); // mov dx, ax; push si
    p.push_far(rectangle);
    p.put(&[0x52]); // push dx
    p.user(81); // FillRect
    p.put(&[0xFF, 0x76, 14]);
    p.push_far(paint);
    p.user(40); // EndPaint
    p.debug("win16: painted\n");
    leave(&mut p, &mut ends);
    p.land(next);

    let next = is(&mut p, 0x0102); // WM_CHAR
    p.put(&[0x83, 0x7E, 10, b'q']); // cmp word [bp+10], 'q'
    let other = p.jump(JNE);
    p.put(&[0xFF, 0x76, 14]);
    p.user(53); // DestroyWindow
    leave(&mut p, &mut ends);
    p.land(other);
    p.debug("win16: key\n");
    leave(&mut p, &mut ends);
    p.land(next);

    let next = is(&mut p, 0x0201); // WM_LBUTTONDOWN
    p.debug("win16: click\n");
    leave(&mut p, &mut ends);
    p.land(next);

    let next = is(&mut p, 0x0002); // WM_DESTROY
    p.debug("win16: destroyed\n");
    p.push(7);
    p.user(6); // PostQuitMessage
    leave(&mut p, &mut ends);
    p.land(next);

    for at in [14, 12, 10, 8, 6] {
        p.put(&[0xFF, 0x76, at]);
    }
    p.user(107); // DefWindowProc
    for at in ends {
        p.land(at);
    }
    p.put(&[0x5E, 0x5D, 0xCA, 10, 0]); // pop si; pop bp; retf 10
    p.file(false)
}
