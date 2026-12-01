//! `land` and `wait`: admission, the kick, and the observer that prints the result.

use crate::config::{Config, short};
use crate::git::Git;
use crate::repo::{Repo, local_git};
use crate::report::{self, CliError};
use crate::store::Store;
use crate::ticket::{Mode, Outcome, Phase, State, TICKET_VERSION, Ticket};
use crate::{envs, worker};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(200);
/// The observer re-kicks the queue this often, so a dead worker never strands a ticket.
const REKICK: Duration = Duration::from_secs(10);

#[derive(clap::Args, Debug)]
pub struct LandArgs {
    /// Branch to land (default: the current branch).
    pub branch: Option<String>,
    /// Run the checks on the candidate and report; do not move the target.
    #[arg(long)]
    pub check: bool,
    /// Land, but keep the worktree, local branch and remote branch.
    #[arg(long)]
    pub keep: bool,
    /// Stored on the ticket and used in the merge commit message.
    #[arg(long)]
    pub note: Option<String>,
    /// Refuse admission unless the branch currently points at this commit.
    #[arg(long, value_name = "SHA")]
    pub expect_tip: Option<String>,
    /// Use the candidate's wheelsdown.toml when the target has none.
    #[arg(long)]
    pub bootstrap: bool,
    #[command(flatten)]
    pub observe: ObserveArgs,
}

#[derive(clap::Args, Debug)]
pub struct ObserveArgs {
    /// Stop observing after this many seconds (exit 3); the land continues.
    #[arg(long, value_name = "SECS")]
    pub wait_timeout: Option<u64>,
    /// Admit and print the ticket id, then return (exit 3).
    #[arg(long)]
    pub no_wait: bool,
    /// One JSON object on stdout; progress on stderr.
    #[arg(long)]
    pub json: bool,
}

pub fn land(args: &LandArgs) -> Result<i32, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let repo = Repo::discover(&cwd)?;
    let git = local_git();
    let store = Store::open(repo.state())?;
    let branch = match &args.branch {
        Some(branch) => branch.clone(),
        None => current_branch(&git, &cwd)?,
    };
    let Some(pinned) = git.resolve(&cwd, &format!("refs/heads/{branch}"))? else {
        return Err(CliError::new(
            format!("no local branch `{branch}`"),
            "commit your work on a local branch, then land it",
        ));
    };
    if let Some(expected) = &args.expect_tip {
        let resolved = git.resolve(&cwd, expected)?;
        if resolved.as_deref() != Some(pinned.as_str()) {
            return Err(CliError::new(
                format!("`{branch}` is at {}, not at {expected}", short(&pinned)),
                "land the commit that was reviewed, or drop --expect-tip",
            ));
        }
    }
    let config = admission_config(&git, &repo, &pinned, args.bootstrap)?;
    if branch == config.target {
        return Err(CliError::new(
            format!("`{branch}` is the target branch"),
            "land a feature branch, not the target itself",
        ));
    }
    if let Some(remote) = &config.remote {
        let checked = crate::pipeline::single_push_url(&git, &repo.common, remote)?;
        if let Err((message, fix)) = checked {
            return Err(CliError::new(message, fix));
        }
    }
    let frozen = envs::freeze(&config.env.pass);
    let proposal = Ticket {
        version: TICKET_VERSION,
        id: String::new(),
        seq: 0,
        created_at: crate::now(),
        updated_at: crate::now(),
        branch: branch.clone(),
        pinned: pinned.clone(),
        target: config.target.clone(),
        mode: if args.check { Mode::Check } else { Mode::Land },
        keep: args.keep,
        note: args.note.clone(),
        remote: config.remote.clone(),
        bootstrap: args.bootstrap,
        network_timeout: config.git.network_timeout,
        pass_names: config.env.pass.clone(),
        env: frozen.env,
        git_env: frozen.git_env,
        sidecar: frozen.secret.keys().cloned().collect(),
        state: State::Queued,
        phase: Phase::Queued,
        worker_pid: None,
        attempts: 0,
        rechecked: false,
        push_retried: false,
        flaky: false,
        comparison_base: None,
        expected_local: None,
        integration_base: None,
        remote_base: None,
        candidate: None,
        landed: None,
        outcome: None,
        message: None,
        failure: None,
        fix: None,
        checks_reused_from: None,
        cleanup: None,
        receipt_key: None,
        receipt_family: None,
        reused_candidate: None,
        cleanup_plan: None,
        added_pass_names: Vec::new(),
        policy_review: None,
    };
    let (ticket, attached) =
        store.with_queue_lock(|| admit(&store, &git, &repo, proposal, &frozen.secret))?;
    let id = &ticket.id;
    let status = if attached {
        "is already queued"
    } else {
        "queued"
    };
    eprintln!(
        "wheelsdown: ticket {id} {status} ({branch} at {})",
        short(&pinned)
    );
    eprintln!("wheelsdown: if this call is interrupted, reattach with: wheelsdown wait {id}");
    worker::kick(&repo, &store)?;
    observe(&repo, &store, id, &args.observe, true)
}

pub fn wait(id: &str, args: &ObserveArgs) -> Result<i32, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let repo = Repo::discover(&cwd)?;
    let store = Store::open(repo.state())?;
    let found = store.find(id).map_err(|error| {
        CliError::new(
            format!("{error:#}"),
            "run `wheelsdown status` to list tickets",
        )
    })?;
    let pending = !found.is_terminal() && found.state != State::NeedsResume;
    worker::kick(&repo, &store)?;
    observe(&repo, &store, id, args, pending)
}

/// What a re-queued ticket should do.
#[derive(Clone, Copy, PartialEq)]
pub enum Again {
    /// Continue delivery of a landing (or a parked ticket) from what Git shows.
    Resume,
    /// Retry cleanup of a recorded, verified landing.
    Cleanup,
}

/// `resume <id>` and `cleanup <id>`: put a recorded ticket back in the queue, then observe it.
pub fn requeue(id: &str, again: Again, args: &ObserveArgs) -> Result<i32, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let repo = Repo::discover(&cwd)?;
    let store = Store::open(repo.state())?;
    if let Ok(recorded) = store.find(id) {
        let absent: Vec<&str> = recorded
            .added_pass_names
            .iter()
            .filter(|name| std::env::var_os(name).is_none())
            .map(String::as_str)
            .collect();
        if again == Again::Resume && !absent.is_empty() {
            return Err(CliError::new(
                format!(
                    "ticket {id} now needs env.pass names this shell does not have: {}",
                    absent.join(", ")
                ),
                format!("export them, then run `wheelsdown resume {id}` again"),
            ));
        }
    }
    let ticket = store
        .with_queue_lock(|| prepare_requeue(&store, id, again))
        .map_err(|error| {
            CliError::new(
                format!("{error:#}"),
                "run `wheelsdown status` to list tickets",
            )
        })?;
    if let Some(ticket) = ticket {
        return Ok(report::print_ticket(&ticket, args.json));
    }
    eprintln!("wheelsdown: ticket {id} queued again; reattach with: wheelsdown wait {id}");
    worker::kick(&repo, &store)?;
    observe(&repo, &store, id, args, true)
}

/// Re-queues the ticket, or returns it unchanged when there is nothing to do.
fn prepare_requeue(store: &Store, id: &str, again: Again) -> anyhow::Result<Option<Ticket>> {
    let mut ticket = store.find(id)?;
    let undelivered = matches!(
        ticket.outcome,
        Some(Outcome::PushPending | Outcome::PushUnconfirmed)
    );
    let eligible = match again {
        Again::Resume => ticket.state == State::NeedsResume || undelivered,
        Again::Cleanup => {
            if ticket.outcome != Some(Outcome::Landed) || ticket.mode != Mode::Land {
                anyhow::bail!(
                    "ticket {id} is not a verified landing; cleanup only continues a recorded, verified landing"
                );
            }
            true
        }
    };
    if !eligible {
        // Running tickets recover on the next kick; finished ones have nothing to resume.
        return Ok(if ticket.is_terminal() {
            Some(ticket)
        } else {
            None
        });
    }
    if again == Again::Cleanup {
        ticket.keep = false;
    }
    // The resumer's environment supplies values that were never persisted.
    let frozen = envs::freeze(&ticket.all_pass_names());
    ticket.sidecar = frozen.secret.keys().cloned().collect();
    if frozen.secret.is_empty() {
        store.remove_sidecar(&ticket.id);
    } else {
        store.write_sidecar(&ticket.id, &frozen.secret)?;
    }
    ticket.state = State::Queued;
    ticket.push_retried = false;
    ticket.outcome = None;
    ticket.message = None;
    ticket.failure = None;
    ticket.fix = None;
    ticket.cleanup = None;
    ticket.updated_at = crate::now();
    store.save(&ticket)?;
    Ok(None)
}

fn current_branch(git: &Git, cwd: &Path) -> Result<String, CliError> {
    let head = git.raw(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    if !head.success() {
        return Err(CliError::new(
            "HEAD is detached; there is no current branch",
            "name the branch: wheelsdown land <branch>",
        ));
    }
    Ok(head.stdout_text())
}

/// Target, remote and `env.pass` names for admission come from the config committed at the
/// main worktree's HEAD (or the candidate's with `--bootstrap`). The worker re-reads the config
/// from the integration base and refuses if `target` or `remote` differ.
pub fn admission_config(
    git: &Git,
    repo: &Repo,
    pinned: &str,
    bootstrap: bool,
) -> Result<Config, CliError> {
    let fix = "fix wheelsdown.toml through a commit on the target";
    let mut found = None;
    if let Some(head) = git.resolve(&repo.main, "HEAD")? {
        found = Config::at_commit(git, &repo.main, &head)
            .map_err(|error| CliError::new(format!("{error:#}"), fix))?;
    }
    if found.is_none() && bootstrap {
        found = Config::at_commit(git, &repo.main, pinned)
            .map_err(|error| CliError::new(format!("{error:#}"), fix))?;
    }
    Ok(found.unwrap_or_default())
}

/// Attaches to a pending ticket with the same intent, or records a new one. Runs under the
/// queue lock.
fn admit(
    store: &Store,
    git: &Git,
    repo: &Repo,
    mut ticket: Ticket,
    secret: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<(Ticket, bool)> {
    let tickets = store.list()?;
    if let Some(existing) = tickets
        .iter()
        .find(|existing| !existing.is_terminal() && existing.same_intent(&ticket))
    {
        return Ok((existing.clone(), true));
    }
    ticket.seq = tickets.last().map_or(1, |last| last.seq + 1);
    ticket.id = new_id(&ticket, |id| tickets.iter().any(|other| other.id == id));
    let pin = format!("refs/wheelsdown/tickets/{}", ticket.id);
    git.run(&repo.common, &["update-ref", &pin, &ticket.pinned, ""])?;
    if !secret.is_empty() {
        store.write_sidecar(&ticket.id, secret)?;
    }
    store.save(&ticket)?;
    Ok((ticket, false))
}

/// Eight hex characters: short enough to type, unique among this repository's tickets.
fn new_id(ticket: &Ticket, taken: impl Fn(&str) -> bool) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut salt = 0u32;
    loop {
        let mut hasher = Sha256::new();
        hasher.update(format!(
            "{nanos}\0{}\0{}\0{}\0{salt}",
            std::process::id(),
            ticket.seq,
            ticket.pinned
        ));
        let id = format!("{:x}", hasher.finalize())[..8].to_string();
        if !taken(&id) {
            return id;
        }
        salt += 1;
    }
}

/// Follows a ticket until it is terminal or parked, or the observer is told to detach.
fn observe(
    repo: &Repo,
    store: &Store,
    id: &str,
    args: &ObserveArgs,
    pending_at_start: bool,
) -> Result<i32, CliError> {
    let started = Instant::now();
    let limit = args.wait_timeout.map(Duration::from_secs);
    let mut last_phase = None;
    let mut last_attempt = 0;
    let mut last_reused = None;
    let mut last_kick = Instant::now();
    loop {
        let ticket = store.find(id)?;
        let settled = ticket.is_terminal() || ticket.state == State::NeedsResume;
        let detached = args.no_wait || limit.is_some_and(|limit| started.elapsed() >= limit);
        // Announced also from the final snapshot, so a quick last step is not lost between
        // polls; a ticket that was already settled when we attached gets only its result.
        if !settled || pending_at_start {
            if ticket.attempts > last_attempt {
                // A later attempt starts only after the checks passed and the target moved.
                if ticket.attempts > 1 {
                    eprintln!(
                        "wheelsdown: {id}: checks passed, but `{}` moved outside the queue; \
                         integrating again (attempt {} of {})",
                        ticket.target,
                        ticket.attempts,
                        crate::pipeline::MAX_INTEGRATIONS
                    );
                }
                last_attempt = ticket.attempts;
            }
            if ticket.reused_candidate.is_some() && ticket.reused_candidate != last_reused {
                eprintln!("wheelsdown: {id}: {}", report::reused_text(&ticket));
                last_reused = ticket.reused_candidate.clone();
            }
        }
        if settled || detached {
            return Ok(report::print_ticket(&ticket, args.json));
        }
        if last_phase != Some(ticket.phase) {
            eprintln!("wheelsdown: {id}: {}", ticket.phase.name());
            last_phase = Some(ticket.phase);
        }
        if last_kick.elapsed() >= REKICK {
            worker::kick(repo, store)?;
            last_kick = Instant::now();
        }
        thread::sleep(POLL);
    }
}
