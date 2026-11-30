//! Child processes in their own process group, with a bounded capture and an optional timeout.
//!
//! Every child inherits the worker's run-lock descriptor (it is opened without close-on-exec),
//! so an orphaned check or Git write keeps the queue blocked instead of racing recovery.

use anyhow::{Context, Result};
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use std::fs::File;
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Largest stdout we parse from a child; beyond it the output is rejected, never truncated.
pub const CAPTURE_LIMIT: usize = 8 * 1024 * 1024;

/// Grace period between SIGTERM and SIGKILL when a timeout fires.
const KILL_GRACE: Duration = Duration::from_secs(10);

/// Grace period between SIGTERM and SIGKILL for group members left after the leader exits.
const LEFTOVER_GRACE: Duration = Duration::from_secs(2);

/// How long captured pipes may stay open after the leader exits.
const DRAIN_LIMIT: Duration = Duration::from_secs(2);

const POLL: Duration = Duration::from_millis(50);
const DRAIN_POLL: Duration = Duration::from_millis(10);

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
/// leader exits, leftover group members get SIGTERM and, if still alive after a short grace,
/// SIGKILL, so a check's background jobs never outlive it. Captured pipes are drained for at
/// most [`DRAIN_LIMIT`] afterwards: a helper that left the group (for example a credential
/// daemon) may hold them open indefinitely, and the output read so far is kept.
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
    stop_group(child.id());
    let mut finished = Finished {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
        timed_out,
        overflow: false,
    };
    if let Some((stdout, stderr)) = readers {
        let deadline = Instant::now() + DRAIN_LIMIT;
        let (out, out_overflow) = stdout.collect(deadline);
        let (err, _) = stderr.collect(deadline);
        finished.stdout = out;
        finished.stderr = err;
        finished.overflow = out_overflow;
    }
    Ok(finished)
}

/// Bytes read from one pipe so far, and whether the reader reached end of file.
#[derive(Default)]
struct Captured {
    kept: Vec<u8>,
    overflow: bool,
    done: bool,
}

/// A pipe reader thread; abandoned (left blocked) if the pipe stays open past the drain limit.
struct Reader {
    captured: Arc<Mutex<Captured>>,
}

impl Reader {
    fn start(source: impl Read + Send + 'static) -> Reader {
        let captured = Arc::new(Mutex::new(Captured::default()));
        let shared = Arc::clone(&captured);
        thread::spawn(move || read_capped(source, CAPTURE_LIMIT, &shared));
        Reader { captured }
    }

    /// Waits until end of file or `deadline`, then returns what was read.
    fn collect(self, deadline: Instant) -> (Vec<u8>, bool) {
        loop {
            {
                let mut captured = lock(&self.captured);
                if captured.done || Instant::now() >= deadline {
                    return (std::mem::take(&mut captured.kept), captured.overflow);
                }
            }
            thread::sleep(DRAIN_POLL);
        }
    }
}

fn lock(captured: &Mutex<Captured>) -> std::sync::MutexGuard<'_, Captured> {
    captured.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn spawn_readers(child: &mut Child) -> (Reader, Reader) {
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    (Reader::start(stdout), Reader::start(stderr))
}

/// Reads everything (so the child never blocks on a full pipe) but keeps at most `limit` bytes.
fn read_capped(mut source: impl Read, limit: usize, captured: &Mutex<Captured>) {
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = match source.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => count,
        };
        let mut captured = lock(captured);
        if captured.kept.len() + count > limit {
            captured.overflow = true;
            continue;
        }
        captured.kept.extend_from_slice(&buffer[..count]);
    }
    lock(captured).done = true;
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

/// Ends what is left of the group led by an exited `leader`: SIGTERM, a short grace, SIGKILL.
fn stop_group(leader: u32) {
    let Some(pid) = i32::try_from(leader).ok().and_then(Pid::from_raw) else {
        return;
    };
    if test_kill_process_group(pid).is_err() {
        return;
    }
    let _ = kill_process_group(pid, Signal::TERM);
    let grace_end = Instant::now() + LEFTOVER_GRACE;
    while Instant::now() < grace_end {
        if test_kill_process_group(pid).is_err() {
            return;
        }
        thread::sleep(POLL);
    }
    let _ = kill_process_group(pid, Signal::KILL);
}

/// Signals the process group led by `leader`; a group that is already gone is not an error.
pub fn signal_group(leader: u32, signal: Signal) {
    let Some(pid) = i32::try_from(leader).ok().and_then(Pid::from_raw) else {
        return;
    };
    let _ = kill_process_group(pid, signal);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    fn alive(pid: &str) -> bool {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let state = stat.rsplit(')').next().unwrap_or_default().trim_start();
        !stat.is_empty() && !state.starts_with('Z')
    }

    #[test]
    fn a_helper_outside_the_group_cannot_hold_the_capture_open() {
        let started = Instant::now();
        let script = "setsid sleep 30 >/dev/null & echo done";
        let finished = run(&mut shell(script), Sink::Capture, None).unwrap();
        assert!(finished.success());
        assert_eq!(finished.stdout_text(), "done");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "drain is bounded"
        );
    }

    #[test]
    fn a_term_resistant_background_child_is_killed_with_the_check() {
        let script = "trap '' TERM; sleep 60 & echo $!";
        let finished = run(&mut shell(script), Sink::Capture, None).unwrap();
        let pid = finished.stdout_text();
        assert!(!pid.is_empty());
        let deadline = Instant::now() + Duration::from_secs(2);
        while alive(&pid) && Instant::now() < deadline {
            thread::sleep(POLL);
        }
        assert!(!alive(&pid), "background child {pid} survived its check");
    }
}
