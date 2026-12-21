//! Named pipes: CreateNamedPipe, ConnectNamedPipe, opening `\\.\pipe\name` with CreateFile, WaitNamedPipe and what
//! goes with them. Calls block, except on a handle opened with FILE_FLAG_OVERLAPPED (overlapped.rs).

use super::*;
use crate::process::named::{self, INBOUND, OUTBOUND, UNLIMITED};
use core::sync::atomic::Ordering;

const MESSAGE_TYPE: u32 = 4;
const MESSAGE_READ: u32 = 2;
const FIRST_INSTANCE: u64 = 0x0008_0000;
const GENERIC_READ: u64 = 0x8000_0000;
const GENERIC_WRITE: u64 = 0x4000_0000;
const GENERIC_ALL: u64 = 0x1000_0000;
const NO_DATA: u32 = 232;
const MORE_DATA: u32 = 234;
const PIPE_CONNECTED: u32 = 535;
const TIMEOUT: u32 = 121;

impl Process {
    fn fail(&mut self, error: u32) -> Done {
        self.win_error = error;
        Done::Return(0)
    }

    /// A descriptor for the end, or None when no more files can be open.
    pub(super) fn add_pipe_file(&mut self, end: PipeEnd, (inherit, overlapped): (bool, bool)) -> Option<u64> {
        let used = self.files.iter().filter(|f| f.is_some()).count();
        if used + 1 > OPEN_LIMIT {
            return None;
        }
        let first = self.files.iter().position(Option::is_none).unwrap_or(self.files.len());
        let file = OpenFile {
            pipe: Some(end),
            device: None,
            path: String::new(),
            data: Vec::new(),
            at: Arc::default(),
            writing: false,
            dir: false,
            ranged: None,
            special: None,
        };
        let descriptor = self.add_file(Some(file), first) as u64;
        self.set_inherit(descriptor, inherit);
        self.set_overlapped(descriptor, overlapped);
        Some(descriptor + HANDLE_BASE)
    }

    /// CreateNamedPipe(name, open mode, pipe mode, instances, out size, in size, timeout, security)
    fn create_named_pipe(&mut self, rsp: u64, wide: bool, a: [u64; 4]) -> u64 {
        let invalid = INVALID_HANDLE as u64;
        let name = if wide { self.wide(a[0], 300) } else { self.path(a[0]) };
        let Some(name) = name.as_deref().and_then(named::short_name) else {
            self.win_error = 123; // ERROR_INVALID_NAME
            return invalid;
        };
        let (open_mode, pipe_mode) = (a[1], a[2] as u32);
        let message = pipe_mode & MESSAGE_TYPE != 0;
        let read_message = pipe_mode & MESSAGE_READ != 0;
        let max = (a[3] & 0xFFFF_FFFF) as u32;
        let access = (open_mode & 3) as u32;
        if (read_message && !message) || max > UNLIMITED || access == 0 {
            self.win_error = 87;
            return invalid;
        }
        let security = self.stack_argument(rsp, 3);
        let inherit = self.asks_inherit(security);
        let created = self.shared.named.lock().create(&name, (access, message, max), open_mode & FIRST_INSTANCE != 0);
        let instance = match created {
            Ok(instance) => instance,
            Err(error) => {
                self.win_error = error;
                return invalid;
            }
        };
        let end = instance.server_end();
        end.message_read.store(read_message, Ordering::Relaxed);
        match self.add_pipe_file(end, (inherit, open_mode & FLAG_OVERLAPPED != 0)) {
            Some(handle) => handle,
            None => {
                self.win_error = 4; // too many open files
                invalid
            }
        }
    }

    /// CreateFile of `\\.\pipe\name`: a client end of an instance that waits.
    pub(super) fn open_pipe_client(&mut self, path: &str, access: u64, flags: (bool, bool)) -> u64 {
        let invalid = INVALID_HANDLE as u64;
        let Some(name) = named::short_name(path) else {
            self.win_error = 2;
            return invalid;
        };
        let claimed = self.shared.named.lock().claim(&name);
        match claimed {
            Ok(instance) => self.join_instance(instance, access, flags),
            Err(error) => {
                self.win_error = error;
                invalid
            }
        }
    }

    /// A client end of a claimed instance, for the access wanted; the claim is given up if that fails.
    pub(super) fn join_instance(&mut self, instance: Arc<named::Instance>, access: u64, flags: (bool, bool)) -> u64 {
        let invalid = INVALID_HANDLE as u64;
        let both = access & GENERIC_ALL != 0;
        let read = both || access & (GENERIC_READ | 1) != 0;
        let write = both || access & (GENERIC_WRITE | 2 | 4) != 0;
        // the server reads what a client writes and the other way round
        let (can_read, can_write) = (instance.access & OUTBOUND != 0, instance.access & INBOUND != 0);
        if (read && !can_read) || (write && !can_write) || (!read && !write) {
            instance.release();
            self.win_error = 5;
            return invalid;
        }
        let (to_server, to_client) = instance.pipes();
        let mut end = match (read, write) {
            (true, true) => PipeEnd::build(&to_client, false, Some(&to_server)),
            (true, false) => PipeEnd::new(&to_client, false),
            _ => PipeEnd::new(&to_server, true),
        };
        let token = Arc::new(());
        instance.attach(&token);
        end.client = Some(token);
        match self.add_pipe_file(end, flags) {
            Some(handle) => {
                task::wake(key(&*instance)); // the server's ConnectNamedPipe
                handle
            }
            None => {
                instance.release();
                self.win_error = 4;
                invalid
            }
        }
    }

    /// The server end behind a handle, with its instance.
    pub(super) fn server_of(&mut self, handle: u64) -> Result<Arc<named::Instance>, u32> {
        let descriptor = self.descriptor_of(handle).ok_or(6u32)?;
        let end = self.file(descriptor).and_then(|f| f.pipe.as_ref()).ok_or(6u32)?;
        end.instance.clone().ok_or(1u32)
    }

    fn connect_named_pipe(&mut self, handle: u64, ov: u64) -> Done {
        let instance = match self.server_of(handle) {
            Ok(instance) => instance,
            Err(error) => return self.fail(error),
        };
        instance.listen();
        if instance.is_claimed() {
            // a client came first (or went already)
            return self.fail(if instance.client_gone() { NO_DATA } else { PIPE_CONNECTED });
        }
        if self.wants_overlapped(handle, ov) {
            return self.overlapped_connect(handle, instance, ov);
        }
        while !instance.is_claimed() {
            if self.interrupted() {
                return self.fail(995); // ERROR_OPERATION_ABORTED
            }
            self.sleep_unlocked(key(&*instance));
        }
        Done::Return(1)
    }

    /// DisconnectNamedPipe: the client is cut off and the instance waits for the next one.
    fn disconnect_named_pipe(&mut self, handle: u64) -> Done {
        let instance = match self.server_of(handle) {
            Ok(instance) => instance,
            Err(error) => return self.fail(error),
        };
        instance.reset();
        let fresh = instance.server_end();
        if let Some(file) = self.descriptor_of(handle).and_then(|d| self.file(d)) {
            if let Some(old) = file.pipe.as_ref() {
                fresh.message_read.store(old.message_read.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            file.pipe = Some(fresh); // the old end is dropped: the old client sees the pipe closed
        }
        Done::Return(1)
    }

    /// WaitNamedPipe(name, milliseconds)
    fn wait_named_pipe(&mut self, name: Option<String>, milliseconds: u64) -> Done {
        let Some(name) = name.as_deref().and_then(named::short_name) else { return self.fail(2) };
        // 0 is the default wait of the pipe: a short one here; 0xFFFFFFFF is for ever
        let milliseconds = if milliseconds & 0xFFFF_FFFF == 0 { 50 } else { milliseconds };
        let deadline = deadline_in(milliseconds);
        loop {
            let waiting = self.shared.named.lock().waiting(&name);
            match waiting {
                None => return self.fail(2),
                Some(true) => return Done::Return(1),
                Some(false) => {}
            }
            if deadline.is_some_and(|d| cpu::ticks() >= d) {
                return self.fail(TIMEOUT);
            }
            if self.interrupted() {
                return self.fail(995);
            }
            self.sleep_unlocked(key(&self.shared.named));
        }
    }

    /// TransactNamedPipe(handle, in, in size, out, out size, &read, overlapped): a write and the read of the reply.
    fn transact_named_pipe(&mut self, rsp: u64, a: [u64; 4]) -> Done {
        let (reply, size, got) = (a[3], self.stack_argument(rsp, 0) & 0xFFFF_FFFF, self.stack_argument(rsp, 1));
        let Some(descriptor) = self.descriptor_of(a[0]) else { return self.no_such_handle() };
        let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return self.no_such_handle() };
        // only a handle that reads messages, which both writes and reads
        if end.out.is_none() || !end.message_read.load(Ordering::Relaxed) {
            return self.fail(1);
        }
        let written = self.write(descriptor, a[1], a[2] & 0xFFFF_FFFF);
        if written < 0 {
            return self.fail(if written == EPIPE { NO_DATA } else { 87 });
        }
        self.winx.more_data = false;
        let n = self.read(descriptor, reply, size);
        if n < 0 {
            return self.fail(87);
        }
        self.store_dword(got, n as u32);
        if core::mem::take(&mut self.winx.more_data) {
            return self.fail(MORE_DATA);
        }
        if n == 0 && size != 0 {
            return self.fail(109);
        }
        Done::Return(1)
    }

    /// SetNamedPipeHandleState(handle, &mode, &collect, &timeout): the read mode
    fn set_pipe_state(&mut self, handle: u64, mode: u64) -> Done {
        let Some(descriptor) = self.descriptor_of(handle) else { return self.no_such_handle() };
        let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return self.no_such_handle() };
        if mode != 0 {
            let mode = self.peek32(mode);
            let message = mode & MESSAGE_READ != 0;
            if message && !end.pipe.is_message() && end.out.as_ref().is_none_or(|o| !o.is_message()) {
                return self.fail(87);
            }
            end.message_read.store(message, Ordering::Relaxed);
        }
        Done::Return(1)
    }

    /// GetNamedPipeInfo(handle, &flags, &out size, &in size, &instances)
    fn pipe_info(&mut self, rsp: u64, a: [u64; 4]) -> Done {
        let Some(descriptor) = self.descriptor_of(a[0]) else { return self.no_such_handle() };
        let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return self.no_such_handle() };
        let message = end.pipe.is_message();
        let server = end.instance.is_some();
        let max = end.instance.as_ref().map_or(UNLIMITED, |i| i.max());
        let size = PIPE_SIZE as u32;
        self.store_dword(a[1], server as u32 | if message { MESSAGE_TYPE } else { 0 });
        self.store_dword(a[2], size);
        self.store_dword(a[3], size);
        let instances = self.stack_argument(rsp, 0);
        self.store_dword(instances, max);
        Done::Return(1)
    }

    /// GetNamedPipeHandleState(handle, &state, &instances, &collect, &timeout, user, user size)
    fn pipe_state(&mut self, rsp: u64, a: [u64; 4]) -> Done {
        let Some(descriptor) = self.descriptor_of(a[0]) else { return self.no_such_handle() };
        let Some(end) = self.file(descriptor).and_then(|f| f.pipe.clone()) else { return self.no_such_handle() };
        let state = if end.message_read.load(Ordering::Relaxed) { MESSAGE_READ } else { 0 };
        let count = match &end.instance {
            Some(instance) => self.shared.named.lock().count(instance.name()),
            None => 1,
        };
        self.store_dword(a[1], state);
        self.store_dword(a[2], count);
        let timeout = self.stack_argument(rsp, 0);
        self.store_dword(a[3], 0);
        self.store_dword(timeout, 0);
        Done::Return(1)
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    match name {
        "CreateNamedPipeA" | "CreateNamedPipeW" => Done::Return(p.create_named_pipe(rsp, name.ends_with('W'), a)),
        "ConnectNamedPipe" => p.connect_named_pipe(a[0], a[1]),
        "DisconnectNamedPipe" => p.disconnect_named_pipe(a[0]),
        "WaitNamedPipeA" => {
            let path = p.path(a[0]);
            p.wait_named_pipe(path, a[1])
        }
        "WaitNamedPipeW" => {
            let path = p.wide(a[0], 300);
            p.wait_named_pipe(path, a[1])
        }
        "TransactNamedPipe" => p.transact_named_pipe(rsp, a),
        "SetNamedPipeHandleState" => p.set_pipe_state(a[0], a[1]),
        "GetNamedPipeInfo" => p.pipe_info(rsp, a),
        "GetNamedPipeHandleState" => p.pipe_state(rsp, a),
        _ => Done::Next,
    }
}
