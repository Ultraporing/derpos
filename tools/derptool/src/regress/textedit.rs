//! textedit: the full-screen text programs `edit`, `less` and `more` on the text console (docs/edit.md). Keys are sent
//! as the bytes a terminal sends (Ctrl+S is 0x13, Up is ESC [ A); what is written is checked with `sum` afterwards,
//! because the screen shows the text too.

use super::*;

const CTRL_S: &[u8] = b"\x13";
const CTRL_X: &[u8] = b"\x18";
const CTRL_W: &[u8] = b"\x17";
const CTRL_O: &[u8] = b"\x0f";

fn keys(bytes: &[u8]) -> Step {
    Step::N(bytes.to_vec())
}

fn edit_steps() -> Vec<Step> {
    steps![
        "mount d0p1 -w",
        // a new file: typing, cursor keys (up, end, down, home), Delete and Backspace, save, exit
        keys(b"edit nf.txt\r"),
        Step::U("new file", 15.0),
        keys(b"abc\rdef"),
        Step::U("line 2:4", 15.0),
        keys(b"\x1b[A\x1b[F!"),
        keys(b"\x1b[B\x1b[HZ"),
        keys(b"\x1b[3~\x7f"),
        keys(CTRL_S),
        Step::U("saved nf.txt: 8 bytes", 15.0),
        keys(CTRL_X),
        Step::W(1.0),
        "sum nf.txt",
        // search, unsaved changes discarded with n
        "write e1.txt one\\ntwo\\nthree\\n",
        keys(b"edit e1.txt\r"),
        Step::U("(3 lines)", 15.0),
        keys(CTRL_W),
        keys(b"thr\r"),
        Step::U("line 3:1", 15.0),
        keys(b"X"),
        keys(CTRL_X),
        Step::U("Save changes?", 15.0),
        keys(b"n"),
        Step::W(1.0),
        "sum e1.txt",
        // changes saved with y when leaving
        keys(b"edit e1.txt\r"),
        Step::U("(3 lines)", 15.0),
        keys(CTRL_W),
        keys(b"two\r"),
        keys(b"\x1b[F!"),
        keys(CTRL_X),
        Step::U("Save changes?", 15.0),
        keys(b"y"),
        Step::W(1.0),
        "sum e1.txt",
        // Save As
        keys(b"edit e1.txt\r"),
        Step::U("(3 lines)", 15.0),
        keys(CTRL_O),
        Step::U("Save as: e1.txt", 15.0),
        keys(b"\x15e2.txt\r"),
        Step::U("saved e2.txt", 15.0),
        keys(CTRL_X),
        Step::W(1.0),
        "sum e2.txt",
        // a read-only volume is not written
        "umount",
        "mount d0p1",
        keys(b"edit e1.txt\r"),
        Step::U("mounted read-only", 15.0),
        keys(b"x"),
        keys(CTRL_S),
        Step::U("not saved", 15.0),
        keys(CTRL_X),
        Step::U("Save changes?", 15.0),
        keys(b"n"),
        Step::W(1.0),
        "sum e1.txt",
        // a file that is not text can only be looked at; a file over 1 MiB is refused
        "umount",
        "mount d0p1 -w",
        "write -x bin1.dat 00 ff 41 0a",
        keys(b"edit bin1.dat\r"),
        Step::U("view only", 15.0),
        keys(b"x"),
        Step::U("can only be looked at", 15.0),
        keys(CTRL_X),
        Step::W(1.0),
        "sum bin1.dat",
        "write -x big3.bin 00",
        "write -x -o 1100000 big3.bin 41",
        "edit big3.bin",
        "rm big3.bin",
        "edit",
        "edit -x"
    ]
}

/// 210 lines L001 to L210, written in pieces the command line takes.
fn page_steps() -> Vec<Step> {
    let mut list: Vec<Step> = Vec::new();
    for part in 0..7 {
        let text: String = (1..=30).map(|n| format!("L{:03}\\n", part * 30 + n)).collect();
        list.push(Step::C(format!("write -a pg.txt {text}")));
    }
    list.extend(steps![
        "sum pg.txt",
        keys(b"less pg.txt\r"),
        Step::U("lines 1-", 15.0),
        keys(b" "),
        Step::W(0.5),
        keys(b"/L177\r"),
        Step::U("\nL177\n", 15.0),
        keys(b"G"),
        Step::U("(END)", 15.0),
        keys(b"q"),
        Step::W(1.0),
        "echo less-done",
        keys(b"cat pg.txt | less\r"),
        Step::U("(input)", 15.0),
        keys(b"G"),
        Step::U("(END)", 15.0),
        keys(b"q"),
        Step::W(1.0),
        "echo pipe-done",
        keys(b"more pg.txt\r"),
        Step::U("lines 1-", 15.0),
        keys(b"G "),
        Step::W(1.0),
        "echo more-done",
        "less nosuch.txt",
        "more",
        "echo x | cat | edit foo"
    ]);
    list
}

pub fn g_textedit(r: &mut R) {
    let mut p = Plan::default();
    let edit = p.add(edit_steps());
    let page = p.add(page_steps());
    let all = r.boot(r.u(), p.steps);

    let o = all.seg(edit);
    r.check(
        "edit: a new file is typed, moved in with the cursor keys, changed with Delete and Backspace and saved",
        o[1].contains("new file")
            && o[1].contains("line 2:4")
            && o[1].contains("[modified]")
            && o[1].contains("saved nf.txt: 8 bytes")
            && o[1].contains("8 bytes, sum 550"),
    );
    r.check(
        "edit: Ctrl+W finds a word, Ctrl+X asks about unsaved changes, n leaves the file as it was",
        o[3].contains("line 3:1") && o[3].contains("Save changes?") && o[3].contains("14 bytes, sum 1234"),
    );
    r.check("edit: y saves when leaving", o[4].contains("15 bytes, sum 1267"));
    r.check(
        "edit: Ctrl+O saves under another name",
        o[5].contains("saved e2.txt") && o[5].contains("15 bytes, sum 1267"),
    );
    r.check(
        "edit: a read-only volume is not written and the message names mount -w",
        o[8].contains("mounted read-only")
            && o[8].contains("not saved: d0p1 is mounted read-only (mount d0p1 -w)")
            && o[8].contains("15 bytes, sum 1267"),
    );
    r.check(
        "edit: a file that is not text can only be looked at",
        o[12].contains("view only") && o[12].contains("can only be looked at") && o[12].contains("4 bytes, sum 330"),
    );
    r.check(
        "edit: a file over 1 MiB is refused",
        o[15].contains("limit is 1048576") && !o[15].contains("Save changes"),
    );
    r.check(
        "edit: without a file name or with a flag it prints the usage",
        o[17].contains("usage: edit") && o[18].contains("usage: edit"),
    );

    let o = all.seg(page);
    r.check(
        "less: the first page, a page down, a search and the end of 210 lines",
        o[8].contains("lines 1-")
            && o[8].contains("\nL001\n")
            && o[8].contains("of 210")
            && o[8].contains("\nL177\n")
            && o[8].contains("(END)")
            && o[8].contains("\nL210\n"),
    );
    r.check("less: q ends and the prompt comes back", o[8].matches("less-done").count() >= 2);
    r.check("less: reads a pipe", o[9].contains("(input)") && o[9].contains("(END)") && o[9].contains("\nL210\n"));
    r.check("more: ends by itself after the end was shown", o[10].matches("more-done").count() >= 2);
    r.check(
        "less, more and edit: missing file, no argument, and a pipe in front of edit are explained",
        o[11].contains("less: nosuch.txt")
            && o[12].contains("usage: more")
            && o[13].contains("cannot read from a pipe"),
    );
}
