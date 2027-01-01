//! Windows, messages and timers.

use super::layouts::{CreateStruct, Message};
use super::*;
use crate::gui::native_place as place;

const WS_VISIBLE: u64 = 0x1000_0000;
const WS_CHILD: u64 = 0x4000_0000;
const WS_DISABLED: u32 = 0x0800_0000;

fn erase_background(p: &mut Process, window: Option<u32>, context: u64) -> bool {
    let color = window.and_then(|id| crate::gui::native::peek(id, |w| w.background)).flatten();
    let (Some(color), Some(dc)) = (color, context_of(p, context)) else { return false };
    let Some((width, height)) = crate::gui::native::peek(dc, |w| (w.width, w.height)) else { return false };
    super::memdc::draw(p, dc, (0, 0, width, height), |w| w.fill(0, 0, width, height, color)).is_some()
}

/// Timers one window may have.
const MAX_TIMERS: usize = 256;

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let none = Done::Return(0);
    match name {
        // ---- user32 and gdi32: windows of programs on the desktop
        "RegisterClassExW" | "RegisterClassW" | "RegisterClassExA" => {
            let layouts::ClassFields { wndproc, background, name: class } =
                p.class_fields(a[0], name != "RegisterClassW");
            let class_name = if name == "RegisterClassExA" { p.path(class) } else { p.wide(class, 256) };
            let Some(class_name) = class_name else { return Done::Return(0) };
            let color = match background {
                0 => None,
                1..=31 => Some(system_color(background as u32 - 1)),
                handle => {
                    handle.checked_sub(OBJECT_BASE).and_then(|n| p.winx.objects.get(n as usize)).and_then(|o| o.1)
                }
            };
            if p.winx.classes.len() >= KEPT_CLASSES {
                p.set_error(8);
                return Done::Return(0);
            }
            p.winx.classes.push((class_name.to_ascii_lowercase(), wndproc, color));
            Done::Return(0xC000 + p.winx.classes.len() as u64 - 1)
        }
        // CreateWindowExW(exstyle, class, title, style, x, y, width, height, parent, menu, instance, parameter)
        "CreateWindowExW" => {
            let (width, height, parameter) =
                (p.stack_argument(rsp, 2) as i32, p.stack_argument(rsp, 3) as i32, p.stack_argument(rsp, 7));
            if !crate::gui::active() {
                console::print_for(
                    p.output_terminal,
                    "\nthis Windows program needs the desktop: start it after 'gui'\n",
                );
                p.set_error(1400);
                return none;
            }
            let class = if a[1] >= 0x1_0000 { p.wide(a[1], 256).map(|c| c.to_ascii_lowercase()) } else { None };
            // controls of the system are children of a window and drawn by the desktop
            let parent = p.stack_argument(rsp, 4);
            if let (Some(c), Some(parent)) = (class.as_deref(), window_of(p, parent))
                && let Some(done) = super::controls::create(p, rsp, a, c, parent)
            {
                return done;
            }
            let entry = match class {
                Some(c) => p.winx.classes.iter().find(|k| k.0 == c).cloned(),
                None => p.winx.classes.get((a[1] as usize).wrapping_sub(0xC000)).cloned(),
            };
            let Some((_, wndproc, background)) = entry else {
                p.set_error(1407);
                return none;
            };
            let title = if a[2] != 0 { p.wide(a[2], 256).unwrap_or_default() } else { String::new() };
            // position and size given are the outer ones on Windows, with the frame and title bar of the style
            let style = place::effective(a[3] as u32);
            let (border, top) = place::insets(style);
            let (x, y) = (a_stack(p, rsp, 0), a_stack(p, rsp, 1));
            // for a top window the menu argument is the menu; the bar takes its height from the client area
            let menu = p.stack_argument(rsp, 5);
            let menu = if crate::gui::native_menu::valid(p.id as u32, menu) { menu } else { 0 };
            let bar = if menu != 0 { crate::gui::native_menu::BAR } else { 0 };
            let (width, height) = if width == i32::MIN || height == i32::MIN {
                (640, 480 - bar)
            } else {
                let near = crate::gui::native::near;
                (near(width).max(60) - 2 * border, near(height).max(60) - top - bar - border)
            };
            let owner_window = window_of(p, parent).unwrap_or(0);
            let id = crate::gui::native::create(p.id as u32, title, width, height, wndproc, background);
            if id == 0 {
                p.set_error(8); // not enough memory
                return none;
            }
            let hwnd = WND_BASE + id as u64;
            crate::gui::native::with(id, |w| {
                w.place.style = style;
                w.menu = menu;
                w.disabled = style & WS_DISABLED != 0;
                // a top window with a parent is owned by it: a dialog by the window that opened it
                if a[3] & WS_CHILD == 0 {
                    w.owner_window = owner_window;
                }
                if x != i32::MIN {
                    let near = crate::gui::native::near;
                    (w.place.x, w.place.y) = (near(x) + border, near(y) + top + bar);
                }
            });
            super::windowextra::add_bars(id, a[3]);
            let (name, class, style) = (a[2], a[1], a[3] as u32);
            let create = p.put_create(CreateStruct { parameter, height, width, style, name, class });
            // WM_NCCREATE and WM_CREATE go to the window procedure before CreateWindowEx returns
            let mut messages = alloc::vec![(wndproc, [hwnd, 0x81, 0, create]), (wndproc, [hwnd, 1, 0, create])];
            // the size limits matter where the user can size the window
            if style & place::THICK_FRAME != 0
                && let Some(info) = p.ask_limits(id)
            {
                messages.push((wndproc, [hwnd, super::windowextra::WM_GETMINMAXINFO, 0, info]));
            }
            if a[3] & WS_VISIBLE != 0 {
                messages.extend(super::winpos::first_show(id, hwnd));
            }
            p.call_chain(rsp, &messages, Some(hwnd))
        }
        "SetForegroundWindow"
        | "BringWindowToTop"
        | "UpdateWindow"
        | "SetActiveWindow"
        | "SetCapture"
        | "ReleaseCapture" => Done::Return(1),
        "IsWindow" | "IsWindowVisible" if control_of(p, a[0]).is_some() => {
            let hidden = crate::gui::native_common::control(a[0], |c| c.common.hidden);
            Done::Return(hidden.is_some_and(|hidden| name == "IsWindow" || !hidden) as u64)
        }
        "IsWindow" | "IsWindowVisible" => {
            Done::Return(window_of(p, a[0]).is_some_and(|id| crate::gui::native::with(id, |_| ()).is_some()) as u64)
        }
        "GetActiveWindow" | "GetParent" => none,
        "GetDesktopWindow" => Done::Return(1),
        "DestroyWindow" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            let procedure = crate::gui::native::with(id, |w| (w.wndproc, w.thread));
            crate::gui::native::close(id);
            let Some((wndproc, owner)) = procedure else { return none };
            let done = p.call_chain(rsp, &[(wndproc, [a[0], 2, 0, 0])], Some(1));
            p.note_sent(&done, owner);
            done
        }
        "PostQuitMessage" => {
            p.post_quit(rsp, a[0] as u32);
            none
        }
        // GetMessageW(&message, window, min, max) waits; PeekMessageW(&message, window, min, max, flags) does not
        "GetMessageW" | "PeekMessageW" => {
            let filter = window_of(p, a[1]);
            // a window of -1 asks for the messages posted to the thread only
            let threads_only = a[1] == u64::MAX;
            let range = (a[2] as u32, a[3] as u32);
            // PM_REMOVE
            let remove = name == "GetMessageW" || p.stack_argument(rsp, 0) & 1 != 0;
            let tid = task::current_tid();
            p.read_limits();
            loop {
                p.poll_overlapped(false); // socket notices and overlapped operations while it waits
                let asked = a[1] == 0 || threads_only;
                let posted = asked.then(|| p.winx.thread_messages.get(tid, range, remove)).flatten();
                let found = match posted.is_some() || threads_only {
                    true => None,
                    false => crate::gui::native::next_message(p.id as u32, filter, cpu::ticks()),
                };
                let (hwnd, message, wparam, lparam) = match found.as_ref() {
                    Some((id, event)) => (WND_BASE + u64::from(*id), event.message, event.wparam, event.lparam),
                    None if let Some((message, wparam, lparam)) = posted => (0, message, wparam, lparam),
                    None => match p.winx.thread_messages.quit(tid) {
                        None => {
                            if name == "PeekMessageW" {
                                return none;
                            }
                            if p.interrupted() {
                                return Done::Return(u64::MAX);
                            }
                            // woken by a new message; the tick is for timers and for a message that just came
                            task::wait(task::message_key(p.id as u32), 1);
                            continue;
                        }
                        Some(code) => (0, 0x12, code as u64, 0),
                    },
                };
                let mods = found.as_ref().map_or(0, |f| f.1.mods);
                if matches!(message, 0x100..=0x109 | 0x111 | 0x201 | 0x204) && hwnd != 0 {
                    p.winx.focus_window = (hwnd - WND_BASE) as u32;
                }
                if (0x100..=0x109).contains(&message) {
                    p.winx.key_mods = mods;
                }
                // a control's WM_NOTIFY points to a structure written for this moment
                let notify = found.as_ref().and_then(|f| f.1.notify);
                let lparam = notify.map_or(lparam, |n| {
                    crate::gui::native_tabs::taken(&n);
                    p.put_notify(&n)
                });
                let time = (cpu::ticks() * 1000 / cpu::TIMER_HZ) as u32;
                if !p.put_message(a[0], &Message { hwnd, message, wparam, lparam }, time) {
                    return Done::Return(u64::MAX);
                }
                return Done::Return(if name == "PeekMessageW" { 1 } else { (message != 0x12) as u64 });
            }
        }
        "TranslateMessage" => none,
        "DispatchMessageW" => {
            let Message { hwnd, message, wparam, lparam } = p.read_message(a[0]);
            let Some(id) = window_of(p, hwnd) else { return none };
            let Some(wndproc) = crate::gui::native::with(id, |w| w.wndproc) else { return none };
            // a timer with a function calls that: function(window, WM_TIMER, id, time)
            if message == 0x113 && lparam != 0 {
                return p.call_chain(
                    rsp,
                    &[(lparam, [hwnd, 0x113, wparam, cpu::ticks() * 1000 / cpu::TIMER_HZ])],
                    None,
                );
            }
            p.call_chain(rsp, &[(wndproc, [hwnd, message as u64, wparam, lparam])], None)
        }
        "SendMessageW" => {
            let procedure = window_of(p, a[0]).and_then(|id| crate::gui::native::with(id, |w| (w.wndproc, w.thread)));
            let Some((wndproc, owner)) = procedure else { return none };
            let done = p.call_chain(rsp, &[(wndproc, a)], None);
            p.note_sent(&done, owner);
            done
        }
        "PostMessageW" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            crate::gui::native::post(id, a[1] as u32, a[2], a[3]);
            Done::Return(1)
        }
        "ChainNext" => {
            // the list is on the stack: the stub that called us was entered by `ret` from the function, so the frame is just below
            let at = rsp.wrapping_sub(8);
            let (index, count, fixed, result) = (
                p.peek64(at.wrapping_add(0x48)).wrapping_add(1),
                p.peek64(at.wrapping_add(0x30)),
                p.peek64(at.wrapping_add(0x40)),
                p.peek64(at.wrapping_add(0x38)),
            );
            if count > 4096 {
                return none; // the list lies on the program's stack and can say anything
            }
            if index == 0 || index > count {
                return none;
            }
            // a DllMain that was asked whether it could start said no
            let finished = at.wrapping_add(0x50 + (index - 1) * 40);
            if p.peek64(finished) & dllcalls::CHECKED != 0 && a[0] as u32 == 0 {
                return p.attach_refused(at, index - 1, count);
            }
            let size = (0x50 + 40 * count).div_ceil(16) * 16;
            if index < count {
                let entry = at.wrapping_add(0x50 + index * 40);
                let (function, args) = (
                    p.peek64(entry),
                    [
                        p.peek64(entry.wrapping_add(8)),
                        p.peek64(entry.wrapping_add(16)),
                        p.peek64(entry.wrapping_add(24)),
                        p.peek64(entry.wrapping_add(32)),
                    ],
                );
                p.store_qword(at.wrapping_add(0x48), index);
                return Done::Enter(function & !dllcalls::CHECKED, at, args);
            }
            p.sent_returned(at);
            Done::Unwind(if fixed != 0 { result } else { a[0] }, at.wrapping_add(size))
        }
        // DefWindowProcW(window, message, wparam, lparam)
        "DefWindowProcW" => {
            let id = window_of(p, a[0]);
            match a[1] as u32 {
                0x10 => {
                    // WM_CLOSE destroys the window
                    let Some(id) = id else { return none };
                    let wndproc = crate::gui::native::with(id, |w| w.wndproc);
                    crate::gui::native::close(id);
                    match wndproc {
                        Some(wndproc) => p.call_chain(rsp, &[(wndproc, [a[0], 2, 0, 0])], Some(0)),
                        None => none,
                    }
                }
                // WM_PAINT: what BeginPaint and EndPaint would do, the erasing included
                0xF => {
                    let Some(id) = id else { return none };
                    let taken = |w: &mut crate::gui::native::Native| {
                        w.paint = false;
                        (core::mem::take(&mut w.erase), w.wndproc)
                    };
                    match crate::gui::native::with(id, taken) {
                        Some((true, wndproc)) if wndproc != 0 => {
                            p.call_chain(rsp, &[(wndproc, [a[0], 0x14, DC_BASE + id as u64, 0])], Some(0))
                        }
                        _ => none,
                    }
                }
                // WM_ERASEBKGND: the class background over the whole context in wparam
                0x14 => Done::Return(erase_background(p, id, a[2]) as u64),
                0x81 | 0x84 => Done::Return(1),
                _ => none,
            }
        }
        // GetWindowTextW(window, buffer, size) and GetWindowTextLengthW(window) of controls and windows
        "GetWindowTextW" | "GetWindowTextLengthW" => {
            let text = if control_of(p, a[0]).is_some() {
                crate::gui::native::child_text(a[0])
            } else {
                window_of(p, a[0]).and_then(|id| crate::gui::native::with(id, |w| w.title.clone()))
            };
            let Some(text) = text else { return none };
            let units: Vec<u16> = text.encode_utf16().collect();
            if name == "GetWindowTextLengthW" {
                return Done::Return(units.len() as u64);
            }
            let room = (a[2] as i32).max(0) as usize;
            if room == 0 || !p.accessible(a[1], room as u64 * 2, true) {
                return none;
            }
            let n = units.len().min(room - 1);
            usercopy::write_slice(a[1], &units[..n]);
            usercopy::write(a[1] + n as u64 * 2, 0u16);
            Done::Return(n as u64)
        }
        "SetWindowTextW" if control_of(p, a[0]).is_some() => {
            let Some(title) = p.wide(a[1], 256) else { return none };
            Done::Return(crate::gui::native::set_child_text(a[0], title) as u64)
        }
        "SetWindowTextW" => {
            let (Some(id), Some(title)) = (window_of(p, a[0]), p.wide(a[1], 256)) else { return none };
            crate::gui::native::with(id, |w| w.title = title);
            Done::Return(1)
        }
        "SetWindowLongPtrW" | "SetWindowLongW" | "GetWindowLongPtrW" | "GetWindowLongW" => {
            let Some(id) = window_of(p, a[0]) else { return none };
            let set = name.starts_with("Set");
            let index = a[1] as i32;
            let value = a[2];
            // GWLP_HWNDPARENT of a top window is its owner (the window a message box keeps disabled)
            if index == -8 {
                // an owner that (in a chain) belongs to this window would make a circle: refused
                let owner = window_of(p, value);
                let above = |o: &u32| crate::gui::native::peek(*o, |w| w.owner_window).filter(|&n| n != 0);
                if set && core::iter::successors(owner, above).take(128).any(|o| o == id) {
                    p.set_error(87);
                    return none;
                }
                let before = crate::gui::native::with(id, |w| {
                    let before = w.owner_window;
                    if set {
                        w.owner_window = owner.unwrap_or(0);
                    }
                    before
                });
                return Done::Return(before.filter(|&o| o != 0).map_or(0, |o| WND_BASE + o as u64));
            }
            // a 32 bit program's longs lie at every 4 bytes, two of them in each slot
            let narrow = p.win32.is_some();
            Done::Return(
                crate::gui::native::with(id, |w| match (index, set) {
                    (-21, false) => w.userdata,
                    (-21, true) => core::mem::replace(&mut w.userdata, value),
                    (-4, false) => w.wndproc,
                    (-4, true) => core::mem::replace(&mut w.wndproc, value),
                    (-16, false) => w.place.style.into(),
                    (-16, true) => core::mem::replace(&mut w.place.style, value as u32).into(),
                    // the extra bytes of a dialog (DWLP_*) and what derpbase.dll keeps about one
                    (0..=36, _) if narrow && index % 4 == 0 => {
                        let (slot, shift) = (&mut w.dialog[index as usize / 8], (index as u32 % 8) * 8);
                        let before = *slot >> shift & u32::MAX as u64;
                        if set {
                            *slot = *slot & !((u32::MAX as u64) << shift) | (value & u32::MAX as u64) << shift;
                        }
                        before
                    }
                    (0..=32, _) if index % 8 == 0 => {
                        let slot = &mut w.dialog[index as usize / 8];
                        if set { core::mem::replace(slot, value) } else { *slot }
                    }
                    _ => 0,
                })
                .unwrap_or(0),
            )
        }
        // RegisterRawInputDevices(devices, count, size): only the mouse (usage page 1, usage 2) is served
        "RegisterRawInputDevices" => {
            if a[2] != 16 || a[1] == 0 || a[1] > 8 || !p.accessible(a[0], a[1] * 16, false) {
                return none;
            }
            for n in 0..a[1] {
                let at = a[0].wrapping_add(n * 16);
                if p.peek32(at) != 0x0002_0001 {
                    continue;
                }
                let (remove, target) = (p.peek32(at.wrapping_add(4)) & 1 != 0, p.peek64(at.wrapping_add(8)));
                let target = window_of(p, target);
                crate::gui::native::of_process(p.id as u32, |w| {
                    if target.is_none_or(|id| id == w.id) {
                        w.raw_mouse = !remove;
                    }
                });
            }
            Done::Return(1)
        }
        // GetRawInputData(handle, command, data, &size, header size): a RAWINPUT of a mouse is 48 bytes
        "GetRawInputData" => {
            let failed = Done::Return(u64::from(u32::MAX));
            if a[1] != 0x1000_0003 || !p.accessible(a[3], 4, true) {
                return failed;
            }
            if a[2] == 0 {
                p.store_dword(a[3], 48);
                return none;
            }
            if p.peek32(a[3]) < 48 || !p.accessible(a[2], 48, true) {
                return failed;
            }
            let (dx, dy, changes, wheel) = crate::gui::native_mouse::unpack(a[0]);
            let mut data = [0u8; 48];
            data[4..8].copy_from_slice(&48u32.to_le_bytes());
            data[28..30].copy_from_slice(&changes.to_le_bytes());
            data[30..32].copy_from_slice(&wheel.to_le_bytes());
            data[36..40].copy_from_slice(&i32::from(dx).to_le_bytes());
            data[40..44].copy_from_slice(&i32::from(dy).to_le_bytes());
            let _ = p.copy_out(a[2], &data);
            Done::Return(48)
        }
        // the pointer is held inside the program's window, whatever rectangle is given
        "ClipCursor" => {
            crate::gui::native::of_process(p.id as u32, |w| w.clip = a[0] != 0);
            Done::Return(1)
        }
        "InvalidateRect" => {
            if let Some(id) = window_of(p, a[0]) {
                crate::gui::native::with(id, |w| (w.paint, w.erase) = (true, w.erase || a[2] != 0));
            }
            Done::Return(1)
        }
        "ValidateRect" => {
            if let Some(id) = window_of(p, a[0]) {
                crate::gui::native::with(id, |w| w.paint = false);
            }
            Done::Return(1)
        }
        // SetTimer(window, id, milliseconds, function)
        "SetTimer" => {
            let Some(window) = window_of(p, a[0]) else { return none };
            let id = if a[1] == 0 { 1 } else { a[1] };
            let interval = ((a[2] & 0xFFFF_FFFF).max(10)) * cpu::TIMER_HZ / 1000;
            crate::gui::native::with(window, |w| {
                w.timers.retain(|t| t.0 != id);
                // a window of a hostile program may ask for new timer ids without end
                if w.timers.len() < MAX_TIMERS {
                    w.timers.push((id, interval.max(1), cpu::ticks() + interval, a[3]));
                }
            });
            Done::Return(id)
        }
        "KillTimer" => {
            if let Some(window) = window_of(p, a[0]) {
                crate::gui::native::with(window, |w| w.timers.retain(|t| t.0 != a[1]));
            }
            Done::Return(1)
        }
        "CreateFontW" | "CreateFontIndirectW" => Done::Return(1),
        _ => Done::Next,
    }
}
