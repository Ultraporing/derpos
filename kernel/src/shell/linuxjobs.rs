//! The roots of `linux` programs that run in the background: their file requests are answered from their system's
//! volumes and their own temporary folder, like those of one in the foreground.

use super::linux::Root;
use super::tmpfs::Tmp;
use crate::files::Files;
use crate::process::{self, Request, Response};
use crate::sync::Mutex;
use alloc::vec::Vec;

struct Job {
    id: u32,
    root: Root,
    tmp: Tmp,
}

static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());

/// Called on the thread that serves the job's requests, before it serves the first.
pub(super) fn add(id: u32, root: Root) {
    let mut jobs = JOBS.lock();
    // what a finished program held goes (its temporary files)
    jobs.retain(|j| process::job_running(j.id));
    jobs.push(Job { id, root, tmp: Tmp::default() });
}

/// Answers a request of job `id` if that is a `linux` program; gives the request back if not.
pub(super) fn serve(files: &mut Files, id: u32, request: Request) -> Result<Response, Request> {
    let mut jobs = JOBS.lock();
    let Some(job) = jobs.iter_mut().find(|j| j.id == id) else { return Err(request) };
    Ok(job.root.serve(files, &mut job.tmp, request))
}
