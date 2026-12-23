//! Named pipes (`\\.\pipe\name`): the names of one run and the instances behind them. What a Windows program creates
//! can be opened by every process of the same run (its children, the programs they start), by none other.

use super::*;
use alloc::sync::Weak;

pub(super) const PREFIX: &str = "\\\\.\\pipe\\";
const NAME_LIMIT: usize = 200;
const NAME_COUNT: usize = 32;
const INSTANCE_LIMIT: usize = 128;
pub(super) const UNLIMITED: u32 = 255;

pub(super) const INBOUND: u32 = 1;
pub(super) const OUTBOUND: u32 = 2;

/// ERROR_ code of a call that cannot be done.
type Fail = u32;

/// One instance of a pipe: a connection of one server handle and one client.
pub(super) struct Instance {
    /// The two directions of the current connection: to the server, to the client.
    pairs: Lock<(Arc<Pipe>, Arc<Pipe>)>,
    /// A client has connected and the server has not disconnected it.
    claimed: AtomicBool,
    /// The server cut the client off and has not listened since: no client may come.
    disconnected: AtomicBool,
    /// Lives while a client handle is open.
    client: Lock<Weak<()>>,
    /// Of the server end: INBOUND, OUTBOUND or both.
    pub(super) access: u32,
    message: bool,
    max: u32,
    name: String,
}

impl Instance {
    pub(super) fn pipes(&self) -> (Arc<Pipe>, Arc<Pipe>) {
        let pairs = self.pairs.lock();
        (pairs.0.clone(), pairs.1.clone())
    }

    pub(super) fn is_message(&self) -> bool {
        self.message
    }

    pub(super) fn max(&self) -> u32 {
        self.max
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// An instance that has no name, so that it is reached through its server handle only (anonymous pipes).
    pub(super) fn anonymous(access: u32, message: bool) -> Arc<Instance> {
        Arc::new(Instance {
            pairs: Lock::new((Pipe::of_type(message), Pipe::of_type(message))),
            claimed: AtomicBool::new(false),
            disconnected: AtomicBool::new(false),
            client: Lock::new(Weak::new()),
            access,
            message,
            max: 1,
            name: String::new(),
        })
    }

    /// Takes the instance for its one client; false if a client has it.
    pub(super) fn take(&self) -> bool {
        self.claimed.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// A client connected: it lives as long as `token`.
    pub(super) fn attach(&self, token: &Arc<()>) {
        *self.client.lock() = Arc::downgrade(token);
    }

    /// ConnectNamedPipe after a disconnect: the instance waits for a client again.
    pub(super) fn listen(&self) {
        if self.disconnected.compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            self.claimed.store(false, Ordering::Release);
        }
    }

    /// What a read or write of the server end says while no client is connected.
    pub(super) fn state_error(&self) -> Option<u32> {
        if self.disconnected.load(Ordering::Acquire) {
            Some(233) // ERROR_PIPE_NOT_CONNECTED
        } else if !self.is_claimed() {
            Some(536) // ERROR_PIPE_LISTENING
        } else {
            None
        }
    }

    /// The claim of a client that could not be served.
    pub(super) fn release(&self) {
        self.claimed.store(false, Ordering::Release);
    }

    pub(super) fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Acquire)
    }

    /// Whether the client of the connection has closed all its handles.
    pub(super) fn client_gone(&self) -> bool {
        self.client.lock().strong_count() == 0
    }

    /// New pipes for the next client: what was left of the old connection is gone.
    pub(super) fn reset(&self) -> (Arc<Pipe>, Arc<Pipe>) {
        let fresh = (Pipe::of_type(self.message), Pipe::of_type(self.message));
        *self.pairs.lock() = fresh.clone();
        *self.client.lock() = Weak::new();
        self.claimed.store(true, Ordering::Release);
        self.disconnected.store(true, Ordering::Release);
        fresh
    }

    /// The server end for `access`, reading from and writing to the pipes of this connection.
    pub(super) fn server_end(self: &Arc<Self>) -> PipeEnd {
        let (to_server, to_client) = self.pipes();
        let mut end = match self.access {
            INBOUND => PipeEnd::new(&to_server, false),
            OUTBOUND => PipeEnd::new(&to_client, true),
            _ => PipeEnd::build(&to_server, false, Some(&to_client)),
        };
        end.instance = Some(self.clone());
        end
    }
}

struct Name {
    name: String,
    message: bool,
    max: u32,
    instances: Vec<Weak<Instance>>,
}

#[derive(Default)]
pub(super) struct Registry {
    names: Vec<Name>,
}

/// The name without the prefix, lower case; None for anything that is not a name of a pipe.
pub(super) fn short_name(path: &str) -> Option<String> {
    let head = path.get(..PREFIX.len())?;
    let rest = path.get(PREFIX.len()..)?;
    let valid = head.eq_ignore_ascii_case(PREFIX)
        && !rest.is_empty()
        && rest.len() <= NAME_LIMIT
        && !rest.contains(['\\', '/', '\0'])
        && !rest.chars().any(|c| c.is_control());
    valid.then(|| rest.to_lowercase())
}

impl Registry {
    fn prune(&mut self) {
        for name in &mut self.names {
            name.instances.retain(|i| i.strong_count() > 0);
        }
        self.names.retain(|n| !n.instances.is_empty());
    }

    /// A new instance, listening. Every instance of a name has the same type and the same limit.
    pub(super) fn create(&mut self, name: &str, mode: (u32, bool, u32), first: bool) -> Result<Arc<Instance>, Fail> {
        let (access, message, max) = mode;
        self.prune();
        if !(1..=UNLIMITED).contains(&max) || !(1..=3).contains(&access) {
            return Err(87);
        }
        let total: usize = self.names.iter().map(|n| n.instances.len()).sum();
        let existing = self.names.iter().position(|n| n.name == name);
        match existing {
            Some(at) => {
                let known = &self.names[at];
                if known.instances.len() as u32 >= known.max {
                    return Err(231);
                }
                if first || known.message != message || known.max != max {
                    return Err(5);
                }
            }
            None if self.names.len() >= NAME_COUNT => return Err(8),
            None => {}
        }
        if total >= INSTANCE_LIMIT {
            return Err(8);
        }
        let instance = Arc::new(Instance {
            pairs: Lock::new((Pipe::of_type(message), Pipe::of_type(message))),
            claimed: AtomicBool::new(false),
            disconnected: AtomicBool::new(false),
            client: Lock::new(Weak::new()),
            access,
            message,
            max,
            name: name.into(),
        });
        let weak = Arc::downgrade(&instance);
        match existing {
            Some(at) => self.names[at].instances.push(weak),
            None => self.names.push(Name { name: name.into(), message, max, instances: alloc::vec![weak] }),
        }
        Ok(instance)
    }

    /// An instance that waits for a client, taken for the caller.
    pub(super) fn claim(&mut self, name: &str) -> Result<Arc<Instance>, Fail> {
        self.prune();
        let known = self.names.iter().find(|n| n.name == name).ok_or(2u32)?;
        for instance in known.instances.iter().filter_map(Weak::upgrade) {
            if instance.claimed.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                return Ok(instance);
            }
        }
        Err(231)
    }

    /// How many instances a name has.
    pub(super) fn count(&mut self, name: &str) -> u32 {
        self.prune();
        self.names.iter().find(|n| n.name == name).map_or(0, |n| n.instances.len() as u32)
    }

    /// For WaitNamedPipe: None if the name does not exist, else whether an instance waits for a client.
    pub(super) fn waiting(&mut self, name: &str) -> Option<bool> {
        self.prune();
        let known = self.names.iter().find(|n| n.name == name)?;
        Some(known.instances.iter().filter_map(Weak::upgrade).any(|i| !i.is_claimed()))
    }
}
