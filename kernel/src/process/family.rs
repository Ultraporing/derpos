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
        let Some(mut slot) = task::reserve() else { return EAGAIN };
        let Ok(mut child) = Process::new() else { return ENOMEM };
        if self.compat_root != 0 && child.prepare_compat().is_err() {
            return ENOMEM; // the child's own view of its 4 GiB, before its pages are copied
        }
        if self.copy_memory(&mut child).is_err() {
            return ENOMEM;
        }
        (child.next_mapping, child.brk, child.aux) = (self.next_mapping, self.brk, self.aux);
        (child.brk_limit, child.map_limit) = (self.brk_limit, self.map_limit);
        let sink = child.space.sink; // its revoked pages show it
        child.space = self.space.inherited();
        child.space.sink = sink;
        child.output_terminal = self.output_terminal;
        for descriptor in 3..3 + self.files.len() as u64 {
            self.write_through(descriptor);
        }
        child.files = self.files.clone();
        // a reserved number is the parent's call's, as on Linux
        for slot in &mut child.files {
            slot.take_if(|file| file.is_reserved());
        }
        if !child.take_devices(&self.devices) {
            return ENOMEM;
        }
        child.screen = self.screen;
        child.stdio = self.stdio.clone();
        child.handlers = self.handlers;
        (child.signal_stack, child.name, child.keys) = (self.signal_stack, self.name, self.keys);
        child.cwd = self.cwd.clone();
        (child.guest_components, child.shadow_locked) = (self.guest_components, self.shadow_locked);
        child.native = self.native;
        (child.command, child.exe) = (self.command.clone(), self.exe.clone());
        child.cloexec = self.cloexec.clone();
        child.shared = self.shared.clone();
        if let Some(own) = Arc::get_mut(&mut child.own) {
            own.parent = Arc::downgrade(&self.own);
            // the whole fork tree pays for GPU buffers from one account (dri_calls.rs)
            own.gpu = self.own.gpu.clone();
        }
        child.publish(self.id);
        child.own.undumpable.store(self.own.undumpable.load(Ordering::Acquire), Ordering::Release);
        child.own.live.store(1, Ordering::Release);
        let (id, own) = (child.id, child.own.clone());
        let pointer = &mut *child as *mut Process as usize;
        child.own.address.store(pointer, Ordering::Relaxed);
        let mut first = frame.thread_copy(if stack != 0 { stack } else { frame.rsp });
        let born = trace::birth(self, &mut first, frame);
        slot.named(id); // its only thread has its id (gettid, ptrace)
        own.lock(); // until the thread is known as a target of signals
        let (handle, tid) = match child.compat_root {
            0 => task::spawn_thread(slot, first, child.root, pointer, task::fs_base(), 0),
            view => task::spawn_thread32(slot, first, child.root, view, pointer, 0, task::segments32()),
        };
        own.targets.add(tid, handle.clone());
        own.first.store(tid, Ordering::Release);
        trace::adopt(self, born, tid, id, own.clone());
        own.unlock();
        self.shared.table.lock().push((id, own.clone()));
        self.shared.family.lock().push(Child { id, parent: self.id, own, handle, reaped: false, process: child });
        id as i64
    }

    /// The file `execve` is to run.
    fn exec_image(&mut self, path: &str) -> Result<Vec<u8>, i64> {
        self.ask(Request::Exec(path.into())).map_err(|e| if e == NOT_OF_SYSTEM { ENOEXEC } else { ENOENT })
    }

    /// execve: the program is replaced by another one in the same process.
    pub(super) fn exec(&mut self, frame: &mut Frame, path: u64, argv: u64, envp: u64) -> i64 {
        let Some(mut path) = self.path(path) else { return EFAULT };
        let mut arguments: Vec<String> = match self.strings(argv) {
            Ok(list) => list.iter().map(|a| String::from_utf8_lossy(a).into_owned()).collect(),
            Err(e) => return e,
        };
        let env = match self.strings(envp) {
            Ok(env) => env,
            Err(e) => return e,
        };
        let mut file = match self.exec_image(&path) {
            Ok(file) => file,
            Err(e) => return e,
        };
        // a script: the program its `#!` line names runs, with the script as its argument (one level)
        if file.starts_with(b"#!") {
            let Some((program, option)) = super::environ::script_line(&file) else { return ENOEXEC };
            let script = core::mem::replace(&mut path, program);
            let front = [Some(path.clone()), option, Some(script)];
            arguments.splice(..arguments.len().min(1), front.into_iter().flatten());
            file = match self.exec_image(&path) {
                Ok(interpreter) => interpreter,
                Err(e) => return e,
            };
        }
        let Ok(mut new) = Process::new() else { return ENOMEM };
        new.exe = path;
        let refs: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let entry = match new.load(&file, &mut |p| self.ask(Request::Load(p.into())).ok()) {
            Ok(entry) => entry,
            Err(e) if e == super::loader::NO_INTERPRETER => return ENOENT,
            Err(_) => return ENOEXEC,
        };
        let Ok(stack) = new.build_stack(&refs, &env) else { return ENOMEM };
        let ended = self.end_other_threads();
        if ended != 0 {
            return ended;
        }
        let parent = self.parent_id();
        // the program goes on in the first thread's id, whichever thread called
        let former = task::current_tid();
        if former != self.id && !self.windows {
            self.own.targets.rename(former, self.id);
            task::take_id(self.id);
        }
        task::set_clear_tid(0); // the address was in the old program
        self.end_mm();
        for descriptor in core::mem::take(&mut self.cloexec) {
            self.close(descriptor);
        }
        core::mem::swap(&mut self.root, &mut new.root);
        core::mem::swap(&mut self.pages, &mut new.pages);
        core::mem::swap(&mut self.space, &mut new.space);
        core::mem::swap(&mut self.devices, &mut new.devices); // the old ones go with the old tables
        self.own.pages.store(self.pages.len(), Ordering::Relaxed);
        core::mem::swap(&mut self.low, &mut new.low);
        self.native = new.native;
        (self.next_mapping, self.brk, self.aux) = (new.next_mapping, new.brk, new.aux);
        (self.brk_limit, self.map_limit, self.compat_root) = (new.brk_limit, new.map_limit, new.compat_root);
        (self.windows, self.cmdline, self.gs_base) = (new.windows, new.cmdline, new.gs_base);
        core::mem::swap(&mut self.win_names, &mut new.win_names);
        core::mem::swap(&mut self.winx, &mut new.winx);
        core::mem::swap(&mut self.exe, &mut new.exe);
        core::mem::swap(&mut self.command, &mut new.command);
        self.publish(parent);
        (self.signal_stack, self.keys) = (None, 0); // the new program's memory is elsewhere
        (self.guest_components, self.shadow_locked) = (0, 0);
        self.own.undumpable.store(false, Ordering::Release);
        self.own.images.fetch_add(1, Ordering::AcqRel);
        self.name = super::extra::DEFAULT_NAME; // the name is the new program's
        for action in self.handlers.iter_mut() {
            if action.handler != 1 {
                *action = SigAction::default(); // caught signals go back to the default
            }
        }
        // 32 and 64 bit programs differ in the code segment, the page tables the CPU runs on and the segments
        task::set_address_space(self.root, self.compat_root); // before the old pages are freed
        task::reset_vector_state();
        task::on_exec();
        if self.gs_base != 0 {
            task::set_gs_base(self.gs_base); // after the selectors, a null one clears the base
        }
        // all registers zero, and back by `iretq`, as after Linux's execve
        *frame = match self.compat_root {
            0 => Frame::user(entry, stack),
            _ => Frame::user32(entry, stack),
        };
        trace::note_exec(self, former);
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
            // nobody waits for a child whose parent has ended: it counts as collected, as init would (Linux)
            for c in family.iter_mut().filter(|c| !c.reaped && c.own.ended.load(Ordering::Acquire)) {
                let parent = c.own.parent.upgrade();
                if parent.is_none_or(|p| p.ended.load(Ordering::Acquire)) {
                    c.reaped = true;
                    self.shared.table.lock().retain(|p| p.0 != c.id);
                }
            }
            let (gone, kept) = core::mem::take(&mut *family).into_iter().partition(|c| c.reaped && over(c));
            *family = kept;
            gone
        };
        // another thread may be in one's memory (procmem.rs), which it is under this lock
        for child in &gone {
            child.own.lock();
            child.own.address.store(0, Ordering::Release);
            child.own.unlock();
        }
        drop(gone); // freed outside the lock
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        // its `Own` stays in the table for the exit code
        self.own.pages.store(0, Ordering::Relaxed);
        self.own.address.store(0, Ordering::Relaxed);
        self.devices.clear(); // their views name entries of the tables that go now
        for &page in &self.pages {
            unsafe { mem::free_frame(page) }
        }
    }
}
