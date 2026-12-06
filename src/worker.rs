//! The detached worker: holds the run lock from claim through the terminal record.

use crate::pipeline;
use crate::repo::Repo;
use crate::store::Store;
use crate::ticket::{HoldDecision, State, Ticket};
use anyhow::{Context, Result};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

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
            .any(|ticket| ticket.is_runnable() || ticket.state == State::Holding);
        if !waiting {
            return Ok(());
        }
    }
}

enum Next {
    Process(Ticket),
    FinalizeHold(Ticket),
    WaitHold(String),
    Idle,
}

fn drain(store: &Store, repo: &Repo) -> Result<()> {
    loop {
        match claim_next(store)? {
            Next::Process(ticket) => {
                let id = ticket.id.clone();
                if let Err(error) = pipeline::process(store, repo, ticket) {
                    eprintln!("[{id}] worker error: {error:#}");
                    return Err(error);
                }
            }
            Next::FinalizeHold(ticket) => {
                let id = ticket.id.clone();
                if let Err(error) = pipeline::finalize_hold(store, repo, ticket) {
                    eprintln!("[{id}] worker error: {error:#}");
                    return Err(error);
                }
            }
            Next::WaitHold(id) => {
                wait_for_hold(store, &id)?;
            }
            Next::Idle => return Ok(()),
        }
    }
}

/// Polls a single holding ticket until confirmed, cancelled or expired, sleeping outside the
/// queue lock so CLI commands never contend with the wait.
fn wait_for_hold(store: &Store, id: &str) -> Result<()> {
    loop {
        let remaining_ms = store.with_queue_lock(|| {
            let ticket = store.find(id)?;
            if ticket.state != State::Holding || ticket.hold_decision.is_some() {
                return Ok(0);
            }
            Ok(ticket.hold_deadline_ms().saturating_sub(crate::now_ms()))
        })?;
        if remaining_ms == 0 {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(remaining_ms.min(250)));
    }
}

/// Picks the next action under `queue.lock`:
/// 1. Recover an interrupted `running` ticket first.
/// 2. Honor an active hold reservation (holding, confirmed, cancelled or expired) ahead of
///    ordinary queued or older resumed tickets.
/// 3. Otherwise claim the oldest queued ticket in FIFO order.
fn claim_next(store: &Store) -> Result<Next> {
    store.with_queue_lock(|| {
        let tickets = store.list()?;
        if let Some(mut ticket) = tickets.iter().find(|t| t.state == State::Running).cloned() {
            ticket.worker_pid = Some(std::process::id());
            ticket.updated_at = crate::now();
            store.save(&ticket)?;
            return Ok(
                if matches!(
                    ticket.hold_decision,
                    Some(HoldDecision::Cancelled | HoldDecision::Expired)
                ) {
                    store.clear_hold_pointer(Some(&ticket.id));
                    Next::FinalizeHold(ticket)
                } else {
                    Next::Process(ticket)
                },
            );
        }
        if let Some(mut ticket) = tickets
            .iter()
            .find(|t| t.state == State::Holding && t.has_reservation())
            .or_else(|| tickets.iter().find(|t| t.has_reservation()))
            .cloned()
        {
            match (ticket.state, ticket.hold_decision) {
                (State::Holding, None) => {
                    if ticket.is_hold_expired(crate::now_ms()) {
                        ticket.hold_decision = Some(HoldDecision::Expired);
                        ticket.state = State::Running;
                        ticket.worker_pid = Some(std::process::id());
                        ticket.updated_at = crate::now();
                        store.save(&ticket)?;
                        store.clear_hold_pointer(Some(&ticket.id));
                        return Ok(Next::FinalizeHold(ticket));
                    }
                    if ticket.worker_pid != Some(std::process::id()) {
                        ticket.worker_pid = Some(std::process::id());
                        store.save(&ticket)?;
                    }
                    store.write_hold_pointer(&ticket.id)?;
                    return Ok(Next::WaitHold(ticket.id));
                }
                (_, Some(HoldDecision::Cancelled | HoldDecision::Expired)) => {
                    ticket.state = State::Running;
                    ticket.worker_pid = Some(std::process::id());
                    ticket.updated_at = crate::now();
                    store.save(&ticket)?;
                    store.clear_hold_pointer(Some(&ticket.id));
                    return Ok(Next::FinalizeHold(ticket));
                }
                (_, Some(HoldDecision::Confirmed)) => {
                    ticket.state = State::Running;
                    ticket.worker_pid = Some(std::process::id());
                    ticket.updated_at = crate::now();
                    store.save(&ticket)?;
                    store.clear_hold_pointer(Some(&ticket.id));
                    return Ok(Next::Process(ticket));
                }
                _ => {}
            }
        }
        store.clear_hold_pointer(None);
        let Some(mut ticket) = tickets.into_iter().find(Ticket::is_runnable) else {
            return Ok(Next::Idle);
        };
        ticket.state = State::Running;
        ticket.worker_pid = Some(std::process::id());
        ticket.updated_at = crate::now();
        store.save(&ticket)?;
        Ok(Next::Process(ticket))
    })
}
