//! fork, execve and wait4.

use super::*;

impl Process {
    /// fork (and clone without CLONE_VM): a copy of the whole program.
    pub(super) fn fork(&mut self, frame: &Frame, stack: u64) -> i64 {
        if self.own.live.load(Ordering::Acquire) != 1 {
            return ENOSYS; // not with several threads
        }
        self.sweep();
        if self.shared.family.lock().iter().filter(|c| !c.reaped).count() >= 16 {
            return EAGAIN;
        }
        let Ok(mut child) = Process::new() else { return ENOMEM };
        if self.compat_root != 0 && child.prepare_compat().is_err() {
            return ENOMEM; // the child's own view of its 4 GiB, before its pages are copied
        }
        if self.copy_memory(&mut child).is_err() {
            return ENOMEM;
        }
        (child.next_mapping, child.brk, child.aux) = (self.next_mapping, self.brk, self.aux);
        (child.brk_limit, child.map_limit) = (self.brk_limit, self.map_limit);
        child.space = self.space.inherited();
        child.output_terminal = self.output_terminal;
        child.files = self.files.clone();
        child.stdio = self.stdio.clone();
        child.handlers = self.handlers;
        (child.signal_stack, child.name) = (self.signal_stack, self.name);
        child.cwd = self.cwd.clone();
        child.own.blocked.store(self.own.blocked.load(Ordering::Acquire), Ordering::Release);
        child.shared = self.shared.clone();
        child.own.live.store(1, Ordering::Release);
        let (id, own) = (child.id, child.own.clone());
        let pointer = &mut *child as *mut Process as usize;
        child.own.address.store(pointer, Ordering::Relaxed);
        let first = frame.thread_copy(if stack != 0 { stack } else { frame.rsp });
        let (handle, _) = match child.compat_root {
            0 => task::spawn_thread(first, child.root, pointer, task::fs_base(), 0),
            view => task::spawn_thread32(first, child.root, view, pointer, 0, task::segments32()),
        };
        self.shared.table.lock().push((id, own.clone()));
        self.shared.family.lock().push(Child { id, parent: self.id, own, handle, reaped: false, process: child });
        id as i64
    }

    /// execve: the program is replaced by another one in the same process.
    pub(super) fn exec(&mut self, frame: &mut Frame, path: u64, argv: u64) -> i64 {
        if self.own.live.load(Ordering::Acquire) != 1 {
            return ENOSYS;
        }
        let Some(path) = self.path(path) else { return EFAULT };
        let mut arguments = Vec::new();
        // a 32 bit program's argv holds 32 bit user addresses, which are moved to where the kernel sees them
        let width = if self.compat_root != 0 { 4 } else { 8 };
        for i in 0..64 {
            if argv == 0 || !self.accessible(argv + i * width, width, false) {
                break;
            }
            let pointer = if width == 4 {
                match unsafe { ((argv + i * 4) as *const u32).read_unaligned() } {
                    0 => 0,
                    user => BASE + user as u64,
                }
            } else {
                unsafe { ((argv + i * 8) as *const u64).read_unaligned() }
            };
            if pointer == 0 {
                break;
            }
            match self.path_text(pointer) {
                Some(a) => arguments.push(a),
                None => return EFAULT,
            }
        }
        let Ok(file) = self.ask(Request::Load(path)) else { return ENOENT };
        let Ok(mut new) = Process::new() else { return ENOMEM };
        let refs: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let Ok(entry) = new.load(&file, &mut |p| self.ask(Request::Load(p.into())).ok()) else { return ENOEXEC };
        if (new.compat_root != 0) != (self.compat_root != 0) {
            return ENOEXEC; // from 32 bit to 64 bit or back changes the code segment: not supported
        }
        let Ok(stack) = new.build_stack(&refs) else { return ENOMEM };
        core::mem::swap(&mut self.root, &mut new.root);
        core::mem::swap(&mut self.pages, &mut new.pages);
        core::mem::swap(&mut self.space, &mut new.space);
        self.own.pages.store(self.pages.len(), Ordering::Relaxed);
        core::mem::swap(&mut self.low, &mut new.low);
        (self.next_mapping, self.brk, self.aux) = (new.next_mapping, new.brk, new.aux);
        (self.brk_limit, self.map_limit, self.compat_root) = (new.brk_limit, new.map_limit, new.compat_root);
        (self.windows, self.cmdline, self.gs_base) = (new.windows, new.cmdline, new.gs_base);
        task::set_gs_base(new.gs_base);
        core::mem::swap(&mut self.win_names, &mut new.win_names);
        core::mem::swap(&mut self.winx, &mut new.winx);
        self.signal_stack = None; // the new program's memory is elsewhere
        self.name = super::extra::DEFAULT_NAME; // the name is the new program's
        for action in self.handlers.iter_mut() {
            if action.handler != 1 {
                *action = SigAction::default(); // caught signals go back to the default
            }
        }
        if self.compat_root != 0 {
            task::set_views32(self.root, self.compat_root); // before the old pages are freed
        } else {
            task::set_root(self.root); // before the old pages are freed
            task::set_fs_base(0);
        }
        frame.saved = [0; 15];
        frame.rip = entry;
        frame.rsp = stack;
        drop(new);
        0
    }

    /// Gives back the memory of children that were waited for and whose threads are over.
    fn sweep(&self) {
        let over = |c: &Child| c.handle.finished() && c.own.threads.lock().iter().all(|h| h.finished());
        let gone: Vec<Child> = {
            let mut family = self.shared.family.lock();
            let (gone, kept) = core::mem::take(&mut *family).into_iter().partition(|c| c.reaped && over(c));
            *family = kept;
            gone
        };
        drop(gone); // freed outside the lock
    }

    /// wait4 for a child made by fork.
    pub(super) fn wait(&mut self, pid: u64, status: u64, options: u64) -> i64 {
        let pid = pid as i64 as i32;
        loop {
            let (found, any) = {
                let mut family = self.shared.family.lock();
                let mut any = false;
                let mut found = None;
                for c in
                    family.iter_mut().filter(|c| !c.reaped && c.parent == self.id && (pid <= 0 || c.id == pid as u32))
                {
                    any = true;
                    if c.own.live.load(Ordering::Acquire) == 0 {
                        c.reaped = true;
                        found = Some((c.id, c.own.exit_code.load(Ordering::Acquire)));
                        break;
                    }
                }
                (found, any)
            };
            if let Some((id, code)) = found {
                if status != 0 && self.accessible(status, 4, true) {
                    let value: u32 = match code {
                        129..=192 => code as u32 - 128, // ended by that signal
                        _ => (code as u32 & 0xFF) << 8,
                    };
                    unsafe { (status as *mut u32).write_unaligned(value) }
                }
                self.sweep();
                return id as i64;
            }
            if !any {
                return ECHILD;
            }
            if options & 1 != 0 {
                return 0;
            }
            if self.interrupted() {
                return EINTR;
            }
            self.sleep_unlocked(key(&self.shared.family));
        }
    }
}
