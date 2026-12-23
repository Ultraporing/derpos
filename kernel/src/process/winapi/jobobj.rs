//! Job objects: a program groups processes it started, to end them together. The processes a member starts belong to
//! its job, as on Windows. Of the limits only "kill on job close" is enforced; any other limit is refused, so that no
//! program believes it holds what it does not.

use super::*;
use sync::JOB;

const JOBS: usize = 16;
const MEMBERS: usize = 64;
const KILL_ON_CLOSE: u32 = 0x2000;
/// Limits that change nothing here: die on unhandled exception (the default), and the two ways out of a job.
const HARMLESS: u32 = 0x400 | 0x800 | 0x1000;
const INVALID_HANDLE: u32 = 6;
const NOT_ENOUGH_MEMORY: u32 = 8;
const BAD_LENGTH: u32 = 24;
const NOT_SUPPORTED: u32 = 50;
const INVALID_PARAMETER: u32 = 87;
const ACCESS_DENIED: u32 = 5;

/// The kernel's part of a job object.
pub(super) struct Job {
    handle: u64,
    members: Vec<u32>, // the processes that were assigned
    total: u32,
    limits: u32,
}

impl Process {
    fn job_index(&mut self, handle: u64) -> Option<usize> {
        if self.object_kind(handle) != Some(JOB) {
            return None;
        }
        self.winx.jobs.iter().position(|j| j.handle == handle)
    }

    /// `CreateJobObject`: a new job, or the one that has the name.
    fn create_job(&mut self, name: u64, wide: bool) -> u64 {
        if self.winx.jobs.len() >= JOBS {
            self.set_error(NOT_ENOUGH_MEMORY);
            return 0;
        }
        let handle = self.create_named(name, wide, JOB, 0, 0);
        if handle != 0 && self.job_index(handle).is_none() {
            self.winx.jobs.push(Job { handle, members: Vec::new(), total: 0, limits: 0 });
        }
        handle
    }

    /// The members and everything they started that still runs.
    fn job_processes(&self, job: usize) -> Vec<u32> {
        let mut ids = self.winx.jobs[job].members.clone();
        let family: Vec<(u32, u32)> = self.shared.family.lock().iter().map(|c| (c.id, c.parent)).collect();
        let mut at = 0;
        while at < ids.len() {
            let parent = ids[at];
            for &(id, _) in family.iter().filter(|c| c.1 == parent) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            at += 1;
        }
        ids.retain(|&id| !self.process_ended(id));
        ids
    }

    /// Ends every process of the job; true if the caller itself is one of them.
    fn end_job(&mut self, job: usize, code: u32) -> bool {
        let ids = self.job_processes(job);
        let own = self.id;
        for &id in ids.iter().filter(|&&id| id != own) {
            self.terminate(id, code);
        }
        self.set_error(0);
        ids.contains(&self.id)
    }

    /// The last handle of a job is closed (`close_object`): with "kill on close" its processes end.
    pub(super) fn job_closed(&mut self, handle: u64) {
        let Some(at) = self.winx.jobs.iter().position(|j| j.handle == handle) else { return };
        if self.winx.jobs[at].limits & KILL_ON_CLOSE != 0 && self.end_job(at, 0) {
            self.terminate(self.id, 0);
        }
        self.winx.jobs.remove(at);
    }

    /// The program ends: its handles close.
    pub(in crate::process) fn jobs_end(&mut self) {
        for at in 0..self.winx.jobs.len() {
            if self.winx.jobs[at].limits & KILL_ON_CLOSE != 0 {
                // not `end_job`: the ending thread may have no TEB any more for a last error
                let own = self.id;
                for id in self.job_processes(at).into_iter().filter(|&id| id != own) {
                    self.terminate(id, 0);
                }
            }
        }
        self.winx.jobs.clear();
    }

    fn assign(&mut self, job: u64, process: u64) -> Result<(), u32> {
        let at = self.job_index(job).ok_or(INVALID_HANDLE)?;
        let id = self.process_handle(process).ok_or(INVALID_HANDLE)?;
        if self.process_ended(id) {
            return Err(ACCESS_DENIED);
        }
        let entry = &mut self.winx.jobs[at];
        if !entry.members.contains(&id) {
            if entry.members.len() >= MEMBERS {
                return Err(NOT_ENOUGH_MEMORY);
            }
            entry.members.push(id);
            entry.total = entry.total.saturating_add(1);
        }
        Ok(())
    }

    /// `SetInformationJobObject(job, class, information, length)`: the basic and the extended limits.
    fn set_job(&mut self, [job, class, data, length]: [u64; 4]) -> Result<(), u32> {
        let at = self.job_index(job).ok_or(INVALID_HANDLE)?;
        let needed = match class as u32 {
            2 => 64,
            9 => 144,
            _ => return Err(NOT_SUPPORTED),
        };
        if (length as u32) < needed || !self.accessible(data, needed as u64, false) {
            return Err(BAD_LENGTH);
        }
        let flags = self.peek32(data + 16);
        if flags & !(KILL_ON_CLOSE | HARMLESS) != 0 {
            return Err(NOT_SUPPORTED);
        }
        self.winx.jobs[at].limits = flags;
        Ok(())
    }

    /// `QueryInformationJobObject(job, class, information, length, &returned)`: accounting and the process list.
    fn query_job(&mut self, [job, class, data, length]: [u64; 4], returned: u64) -> Result<(), u32> {
        let at = self.job_index(job).ok_or(INVALID_HANDLE)?;
        let ids = self.job_processes(at);
        let total = self.winx.jobs[at].total;
        let record = match class as u32 {
            // JOBOBJECT_BASIC_ACCOUNTING_INFORMATION: times, page faults, total, active, terminated
            1 => {
                let mut record = alloc::vec![0u8; 48];
                record[36..40].copy_from_slice(&total.max(ids.len() as u32).to_le_bytes());
                record[40..44].copy_from_slice(&(ids.len() as u32).to_le_bytes());
                record
            }
            // JOBOBJECT_BASIC_PROCESS_ID_LIST
            3 => {
                let mut record = Vec::new();
                record.extend_from_slice(&(ids.len() as u32).to_le_bytes());
                record.extend_from_slice(&(ids.len() as u32).to_le_bytes());
                ids.iter().for_each(|&id| record.extend_from_slice(&(id as u64).to_le_bytes()));
                record
            }
            _ => return Err(NOT_SUPPORTED),
        };
        if (length & 0xFFFF_FFFF) < record.len() as u64 {
            return Err(BAD_LENGTH);
        }
        self.copy_out(data, &record).map_err(|_| INVALID_PARAMETER)?;
        self.store_dword(returned, record.len() as u32);
        Ok(())
    }
}

pub(super) fn call(p: &mut Process, rsp: u64, name: &str, a: [u64; 4]) -> Done {
    let answer = |p: &mut Process, result: Result<(), u32>| match result {
        Ok(()) => Done::Return(1),
        Err(error) => {
            p.set_error(error);
            Done::Return(0)
        }
    };
    match name {
        // CreateJobObject(attributes, name)
        "CreateJobObjectA" | "CreateJobObjectW" => Done::Return(p.create_job(a[1], name.ends_with('W'))),
        "AssignProcessToJobObject" => {
            let done = p.assign(a[0], a[1]);
            answer(p, done)
        }
        "SetInformationJobObject" => {
            let done = p.set_job(a);
            answer(p, done)
        }
        "QueryInformationJobObject" => {
            let returned = p.stack_argument(rsp, 0);
            let done = p.query_job(a, returned);
            answer(p, done)
        }
        // IsProcessInJob(process, job or null, &result)
        "IsProcessInJob" => {
            let done = p.process_handle(a[0]).ok_or(INVALID_HANDLE).and_then(|id| {
                let jobs: Vec<usize> = match a[1] {
                    0 => (0..p.winx.jobs.len()).collect(),
                    job => alloc::vec![p.job_index(job).ok_or(INVALID_HANDLE)?],
                };
                let inside = jobs.into_iter().any(|at| p.job_processes(at).contains(&id));
                p.store_dword(a[2], inside as u32);
                Ok(())
            });
            answer(p, done)
        }
        "TerminateJobObject" => match p.job_index(a[0]) {
            Some(at) => match p.end_job(at, a[1] as u32) {
                true => Done::Exit(a[1] as i32),
                false => Done::Return(1),
            },
            None => answer(p, Err(INVALID_HANDLE)),
        },
        _ => Done::Next,
    }
}
