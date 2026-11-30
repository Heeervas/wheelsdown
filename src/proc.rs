//! Child processes in their own process group, with a bounded capture and an optional timeout.
//!
//! Every child inherits the worker's run-lock descriptor (it is opened without close-on-exec),
//! so an orphaned check or Git write keeps the queue blocked instead of racing recovery.

use anyhow::{Context, Result};
use rustix::process::{Pid, Signal, kill_process_group};
use std::fs::File;
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Largest stdout we parse from a child; beyond it the output is rejected, never truncated.
pub const CAPTURE_LIMIT: usize = 8 * 1024 * 1024;

/// Grace period between SIGTERM and SIGKILL when a timeout fires.
const KILL_GRACE: Duration = Duration::from_secs(10);

const POLL: Duration = Duration::from_millis(50);

pub struct Finished {
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub overflow: bool,
}

impl Finished {
    pub fn success(&self) -> bool {
        !self.timed_out && !self.overflow && self.status.is_some_and(|status| status.success())
    }

    /// Exit code, or `128 + signal` when the child was killed by a signal.
    pub fn code(&self) -> Option<i32> {
        let status = self.status?;
        if let Some(code) = status.code() {
            return Some(code);
        }
        status.signal().map(|signal| 128 + signal)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim_end().to_string()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

/// Where a child's output goes: captured through pipes, or appended to a log file.
pub enum Sink {
    Capture,
    Log(File),
}

/// Runs `command` in a new process group with stdin from /dev/null and waits for it.
///
/// On timeout the whole group receives SIGTERM, then SIGKILL after a grace period. After the
/// leader exits, leftover group members are terminated so a check's background jobs cannot
/// outlive it while holding the run lock.
pub fn run(command: &mut Command, sink: Sink, timeout: Option<Duration>) -> Result<Finished> {
    command.stdin(Stdio::null()).process_group(0);
    let capturing = matches!(sink, Sink::Capture);
    match sink {
        Sink::Capture => {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        Sink::Log(file) => {
            let copy = file.try_clone().context("cannot duplicate log file")?;
            command.stdout(Stdio::from(file)).stderr(Stdio::from(copy));
        }
    }
    let program = command.get_program().to_string_lossy().to_string();
    let mut child = command
        .spawn()
        .with_context(|| format!("cannot start {program}"))?;
    let readers = if capturing {
        Some(spawn_readers(&mut child))
    } else {
        None
    };
    let (status, timed_out) = wait_with_timeout(&mut child, timeout)?;
    signal_group(child.id(), Signal::TERM);
    let mut finished = Finished {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
        timed_out,
        overflow: false,
    };
    if let Some((stdout, stderr)) = readers {
        let (out, out_overflow) = stdout.join().unwrap_or_default();
        let (err, _) = stderr.join().unwrap_or_default();
        finished.stdout = out;
        finished.stderr = err;
        finished.overflow = out_overflow;
    }
    Ok(finished)
}

type Reader = JoinHandle<(Vec<u8>, bool)>;

fn spawn_readers(child: &mut Child) -> (Reader, Reader) {
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    (
        thread::spawn(move || read_capped(stdout, CAPTURE_LIMIT)),
        thread::spawn(move || read_capped(stderr, CAPTURE_LIMIT)),
    )
}

/// Reads everything (so the child never blocks on a full pipe) but keeps at most `limit` bytes.
fn read_capped(mut source: impl Read, limit: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut overflow = false;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = match source.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => count,
        };
        if kept.len() + count > limit {
            overflow = true;
            continue;
        }
        kept.extend_from_slice(&buffer[..count]);
    }
    (kept, overflow)
}

fn wait_with_timeout(
    child: &mut Child,
    timeout: Option<Duration>,
) -> Result<(Option<ExitStatus>, bool)> {
    let deadline = timeout.map(|limit| Instant::now() + limit);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((Some(status), false));
        }
        if deadline.is_some_and(|at| Instant::now() >= at) {
            break;
        }
        thread::sleep(POLL);
    }
    signal_group(child.id(), Signal::TERM);
    let grace_end = Instant::now() + KILL_GRACE;
    while Instant::now() < grace_end {
        if child.try_wait()?.is_some() {
            break;
        }
        thread::sleep(POLL);
    }
    signal_group(child.id(), Signal::KILL);
    let status = child.wait()?;
    Ok((Some(status), true))
}

/// Signals the process group led by `leader`; a group that is already gone is not an error.
pub fn signal_group(leader: u32, signal: Signal) {
    let Some(pid) = i32::try_from(leader).ok().and_then(Pid::from_raw) else {
        return;
    };
    let _ = kill_process_group(pid, signal);
}
