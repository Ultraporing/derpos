//! A batch of commands on the pipes, with and without streams.

use super::*;

/// How long one batch may take.
const TIMEOUT: u64 = 20_000;
/// The data of a command has moved by the time the device reports it: little patience after that.
const LATE: u64 = 2000;

impl Uas {
    /// Sends the command IUs of a batch with tags `first`, `first + 1`, ...
    fn send(&mut self, c: &mut Controller, device: usize, jobs: &[Job], first: u16) -> Result<()> {
        let mut list = [(0, 0); DEPTH];
        for (n, job) in jobs.iter().enumerate() {
            let at = n * 32;
            self.io.bytes()[at..at + 32].copy_from_slice(&iu::command(first + n as u16, &job.cdb));
            list[n] = (self.io.phys() + at as u64, 32);
        }
        c.queue_list(device, self.command, 0, &list[..jobs.len()]).map_err(|_| "cannot queue the commands")
    }

    pub(super) fn commands_sent(&self, c: &mut Controller, device: usize) -> Result<()> {
        let command = self.command;
        if !c.wait_pipes(device, LATE, |c| !c.pipe_busy(device, command, 0)) {
            return Err("the command pipe hangs");
        }
        match c.pipe_take(device, command, 0) {
            Ok(Some(_)) => Ok(()),
            _ => Err("the command pipe failed"),
        }
    }

    fn data_pipe(&self, job: &Job) -> u8 {
        if job.read { self.input } else { self.output }
    }

    fn queue_data(&self, c: &mut Controller, device: usize, job: &Job, stream: u16) -> Result<()> {
        let list = [(job.data, job.length as u32)];
        c.queue_list(device, self.data_pipe(job), stream, &list).map_err(|_| "cannot queue the data")
    }

    /// The bytes of the finished data transfer of `job`.
    fn data_done(&self, c: &mut Controller, device: usize, job: &Job, stream: u16) -> Result<usize> {
        let pipe = self.data_pipe(job);
        if !c.wait_pipes(device, LATE, |c| !c.pipe_busy(device, pipe, stream)) {
            return Err("the data did not arrive");
        }
        match c.pipe_take(device, pipe, stream) {
            Ok(Some(n)) => Ok(n),
            _ => Err("data transfer failed"),
        }
    }

    /// Any of the four pipes halted by an error?
    fn failed(&self, c: &Controller, device: usize) -> bool {
        [self.command, self.status, self.input, self.output].into_iter().any(|p| c.pipe_failed(device, p))
    }

    /// SuperSpeed: status and data of every command wait on its stream before the command goes out.
    pub(super) fn run_streams(&mut self, c: &mut Controller, device: usize, jobs: &[Job]) -> Result<Vec<Answer>> {
        for (n, job) in jobs.iter().enumerate() {
            let stream = n as u16 + 1;
            self.queue_status(c, device, n, stream)?;
            if job.length > 0 {
                self.queue_data(c, device, job, stream)?;
            }
        }
        self.send(c, device, jobs, 1)?;
        let (status, count) = (self.status, jobs.len() as u16);
        let done = c.wait_pipes(device, TIMEOUT, |c| {
            self.failed(c, device) || (1..=count).all(|stream| !c.pipe_busy(device, status, stream))
        });
        self.note_arrived(jobs.len());
        if !done || self.failed(c, device) {
            return Err("no status (time-out or halted pipe)");
        }
        self.commands_sent(c, device)?;
        let mut answers = Vec::with_capacity(jobs.len());
        let mut unused = Vec::new(); // data transfers of failed commands that never happen
        for (n, job) in jobs.iter().enumerate() {
            let stream = n as u16 + 1;
            let got = self.status_length(c, device, stream)?;
            let at = STATUS_AT + n * STATUS_LEN;
            let Some(iu::Iu::Sense { tag, status, sense, .. }) = iu::parse(&self.io.bytes()[at..at + got]) else {
                return Err("bad status unit");
            };
            if tag != stream {
                return Err("status unit with the wrong tag");
            }
            let mut moved = 0;
            if job.length > 0 {
                if status == 0 || !c.pipe_busy(device, self.data_pipe(job), stream) {
                    moved = self.data_done(c, device, job, stream)?;
                } else {
                    unused.push((self.data_pipe(job), stream));
                }
            }
            answers.push(Answer { status, sense, got: moved });
        }
        // last: stopping an endpoint forgets what is pending on all its streams
        for (pipe, stream) in unused {
            if !c.cancel(device, pipe, stream) {
                return Err("cannot take a data transfer back");
            }
        }
        Ok(answers)
    }

    /// High speed: one status transfer at a time; data when the device says that it is ready for it.
    pub(super) fn run_plain(&mut self, c: &mut Controller, device: usize, jobs: &[Job]) -> Result<Vec<Answer>> {
        let first = self.tags(jobs.len() as u16);
        let mut answers: [Option<Answer>; DEPTH] = [None; DEPTH];
        let mut moved: [Option<usize>; DEPTH] = [None; DEPTH];
        let mut asked = [false; DEPTH];
        let mut moving: Option<usize> = None; // the command whose data transfer is queued
        self.queue_status(c, device, 0, 0)?;
        self.send(c, device, jobs, first)?;
        let end = Deadline::after_ms(TIMEOUT);
        let mut open = jobs.len();
        while open > 0 {
            let status_pipe = self.status;
            let done =
                c.wait_pipes(device, TIMEOUT, |c| self.failed(c, device) || !c.pipe_busy(device, status_pipe, 0));
            if !done || self.failed(c, device) || end.expired() {
                return Err("no status (time-out or halted pipe)");
            }
            let got = self.status_length(c, device, 0)?;
            let parsed = iu::parse(&self.io.bytes()[STATUS_AT..STATUS_AT + got]);
            let tag = match parsed {
                Some(iu::Iu::Ready { tag, .. } | iu::Iu::Sense { tag, .. }) => tag,
                _ => return Err("bad status unit"),
            };
            // each command is answered once, and only a command of this batch
            let n = tag.wrapping_sub(first) as usize;
            if n >= jobs.len() || answers[n].is_some() {
                return Err("status unit with the wrong tag");
            }
            let job = &jobs[n];
            match parsed {
                Some(iu::Iu::Ready { read, .. }) => {
                    if job.length == 0 || job.read != read || asked[n] {
                        return Err("unexpected ready unit");
                    }
                    if let Some(m) = moving.take() {
                        moved[m] = Some(self.data_done(c, device, &jobs[m], 0)?);
                    }
                    self.queue_data(c, device, job, 0)?;
                    (asked[n], moving) = (true, Some(n));
                }
                Some(iu::Iu::Sense { status, sense, deferred, .. }) => {
                    self.note(status, sense, deferred);
                    if moving == Some(n) {
                        moving = None;
                        if status == 0 || !c.pipe_busy(device, self.data_pipe(job), 0) {
                            moved[n] = Some(self.data_done(c, device, job, 0)?);
                        } else if !c.cancel(device, self.data_pipe(job), 0) {
                            return Err("cannot take a data transfer back");
                        }
                    }
                    if status == 0 && job.length > 0 && !asked[n] {
                        return Err("good status without data");
                    }
                    answers[n] = Some(Answer { status, sense, got: moved[n].unwrap_or(0) });
                    open -= 1;
                }
                _ => return Err("bad status unit"),
            }
            if open > 0 {
                self.queue_status(c, device, 0, 0)?;
            }
        }
        self.commands_sent(c, device)?;
        answers[..jobs.len()].iter().map(|a| a.ok_or("missing answer")).collect()
    }
}
