//! The detached worker: holds the run lock from claim through the terminal record.

use crate::pipeline;
use crate::repo::Repo;
use crate::store::Store;
use crate::ticket::{State, Ticket};
use anyhow::{Context, Result};
use std::path::Path;
use std::process::{Command, Stdio};

/// Hidden subcommand that runs the worker.
pub const WORKER_COMMAND: &str = "__worker";
/// Hidden subcommand that starts a new session, spawns the worker and exits at once, so the
/// worker is reparented away from the submitter's process tree (a harness that kills the
/// whole tree of a timed-out shell call does not reach it).
pub const DETACH_COMMAND: &str = "__detach";

/// Starts a detached worker. It exits at once when another worker holds the run lock;
/// that worker re-checks the queue after releasing the lock, so no ticket is stranded.
pub fn kick(repo: &Repo, store: &Store) -> Result<()> {
    let mut intermediate = spawn_self(DETACH_COMMAND, &repo.common, &store.logs())?;
    let status = intermediate
        .wait()
        .context("cannot start the wheelsdown worker")?;
    if !status.success() {
        anyhow::bail!(
            "cannot start the wheelsdown worker (detach helper exited with {status}); see {}",
            store.logs().join("worker.log").display()
        );
    }
    Ok(())
}

/// The intermediate process: new session, spawn the worker, exit.
pub fn detach(common: &Path) -> Result<()> {
    rustix::process::setsid().context("cannot start a new session")?;
    let repo_state = common.join(crate::repo::STATE_DIR);
    spawn_self(WORKER_COMMAND, common, &repo_state.join("logs"))?;
    Ok(())
}

fn spawn_self(command: &str, common: &Path, logs: &Path) -> Result<std::process::Child> {
    let exe = std::env::current_exe().context("cannot locate the wheelsdown binary")?;
    let log = crate::store::private_log(&logs.join("worker.log"), false)?;
    Command::new(exe)
        .arg(command)
        .arg(common)
        .current_dir(common)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("cannot start the wheelsdown worker")
}

pub fn run(common: &Path) -> Result<()> {
    std::env::set_current_dir(common)?;
    let repo = Repo::from_common(common)?;
    let store = Store::open(repo.state())?;
    loop {
        if !store.try_run_lock()? {
            return Ok(());
        }
        store.with_queue_lock(|| store.remove_finished_sidecars())?;
        drain(&store, &repo)?;
        crate::store::release_run_lock();
        let waiting = store
            .list()?
            .iter()
            .any(|ticket| ticket.state == State::Queued);
        if !waiting {
            return Ok(());
        }
    }
}

fn drain(store: &Store, repo: &Repo) -> Result<()> {
    while let Some(ticket) = claim(store)? {
        let id = ticket.id.clone();
        if let Err(error) = pipeline::process(store, repo, ticket) {
            eprintln!("[{id}] worker error: {error:#}");
            return Err(error);
        }
    }
    Ok(())
}

/// Takes the oldest runnable ticket. A `running` ticket seen while we hold the run lock was
/// claimed by a worker that died; the pipeline recovers it from what Git shows, not from its
/// phase label.
fn claim(store: &Store) -> Result<Option<Ticket>> {
    store.with_queue_lock(|| {
        let Some(mut ticket) = store.list()?.into_iter().find(Ticket::is_runnable) else {
            return Ok(None);
        };
        ticket.state = State::Running;
        ticket.worker_pid = Some(std::process::id());
        ticket.updated_at = crate::now();
        store.save(&ticket)?;
        Ok(Some(ticket))
    })
}
