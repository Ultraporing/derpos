//! fork and execve (waiting for the children: wait.rs).

use super::*;

impl Process {
    /// fork (and clone without CLONE_VM): a copy of the whole program. The child has one thread, the calling one;
    /// the caller's process lock keeps the memory map still while it is copied.
    pub(super) fn fork(&mut self, frame: &Frame, stack: u64) -> i64 {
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
        child.shared = self.shared.clone();
        if let Some(own) = Arc::get_mut(&mut child.own) {
            own.parent = Arc::downgrade(&self.own);
        }
        child.own.live.store(1, Ordering::Release);
        let (id, own) = (child.id, child.own.clone());
        let pointer = &mut *child as *mut Process as usize;
        child.own.address.store(pointer, Ordering::Relaxed);
        let first = frame.thread_copy(if stack != 0 { stack } else { frame.rsp });
        own.lock(); // until the thread is known as a target of signals
        let (handle, tid) = match child.compat_root {
            0 => task::spawn_thread(first, child.root, pointer, task::fs_base(), 0),
            view => task::spawn_thread32(first, child.root, view, pointer, 0, task::segments32()),
        };
        own.targets.add(tid, handle.clone());
        own.unlock();
        self.shared.table.lock().push((id, own.clone()));
        self.shared.family.lock().push(Child { id, parent: self.id, own, handle, reaped: false, process: child });
        id as i64
    }

    /// execve: the program is replaced by another one in the same process.
    pub(super) fn exec(&mut self, frame: &mut Frame, path: u64, argv: u64) -> i64 {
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
        let ended = self.end_other_threads();
        if ended != 0 {
            return ended;
        }
        task::set_clear_tid(0); // the address was in the old program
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

    /// Before `execve` replaces the memory: every other thread of the process ends (killed_for), and this waits until
    /// none of them is on the old page tables any more. 0, or why the program is not replaced.
    fn end_other_threads(&mut self) -> i64 {
        let me = task::current_tid();
        if self.own.execing.compare_exchange(0, me, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return EINTR; // another thread is at it: this one ends on the way back
        }
        let deadline = cpu::ticks() + 5 * cpu::TIMER_HZ;
        let mut result = 0;
        while self.own.targets.others_running(me) {
            if self.shared.kill.load(Ordering::Acquire) || self.own.exiting.load(Ordering::Acquire) {
                result = EINTR;
                break;
            }
            if cpu::ticks() > deadline {
                result = EAGAIN;
                break;
            }
            self.sleep_unlocked(key(&self.own.execing));
        }
        self.own.execing.store(0, Ordering::Release);
        result
    }

    /// Gives back the memory of children that were waited for and whose threads are over.
    pub(super) fn sweep(&self) {
        let over = |c: &Child| c.handle.finished() && c.own.threads.lock().iter().all(|h| h.finished());
        let gone: Vec<Child> = {
            let mut family = self.shared.family.lock();
            let (gone, kept) = core::mem::take(&mut *family).into_iter().partition(|c| c.reaped && over(c));
            *family = kept;
            gone
        };
        drop(gone); // freed outside the lock
    }
}
