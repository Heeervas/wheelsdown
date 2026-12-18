//! `land` and `wait`: admission, the kick, and the observer that prints the result.

use crate::config::{Config, short, validate_gh_user};
use crate::git::Git;
use crate::repo::{Repo, local_git};
use crate::report::{self, CliError};
use crate::store::Store;
use crate::ticket::{
    DEFAULT_HOLD_SECS, HOLD_TICKET_VERSION, HoldDecision, MAX_HOLD_SECS, Mode, Outcome,
    PUSH_BRANCH_TICKET_VERSION, Phase, State, TICKET_VERSION, Ticket,
};
use crate::{envs, worker};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const FAST_POLL: Duration = Duration::from_millis(25);
const FAST_POLL_WINDOW: Duration = Duration::from_secs(2);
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
    /// Run the checks and hold the landing slot until `confirm`, `cancel` or timeout.
    #[arg(long, conflicts_with = "check")]
    pub hold: bool,
    /// Seconds to hold the landing slot after checks pass (default: 180, max: 600).
    #[arg(long, value_name = "SECS", requires = "hold")]
    pub hold_timeout: Option<u64>,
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
    /// Override the target branch to land onto (default: `target` in wheelsdown.toml).
    #[arg(long, value_name = "BRANCH")]
    pub target: Option<String>,
    /// Switch `gh` account (`user` or `user@hostname`) before network Git calls.
    #[arg(long, value_name = "USER")]
    pub gh_user: Option<String>,
    /// Push the landed commit to this remote branch instead of the target (the local target
    /// still advances).
    #[arg(long, value_name = "BRANCH", conflicts_with = "check")]
    pub push_branch: Option<String>,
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
    if let Some(user) = &args.gh_user {
        validate_gh_user(user).map_err(|error| {
            CliError::new(
                format!("{error:#}"),
                "pass a valid account name (`user` or `user@hostname`) to --gh-user",
            )
        })?;
    }
    if let Some(override_target) = &args.target {
        if override_target.trim().is_empty() {
            return Err(CliError::new(
                "--target cannot be empty",
                "pass an existing local branch name to --target",
            ));
        }
        if git
            .resolve(&repo.common, &format!("refs/heads/{override_target}"))?
            .is_none()
        {
            return Err(CliError::new(
                format!("no local target branch `{override_target}`"),
                format!("create `{override_target}` locally, then land onto it"),
            ));
        }
    }
    let config = admission_config(&git, &repo, &pinned, args.bootstrap, args.target.as_deref())?;
    let target = args.target.clone().unwrap_or_else(|| config.target.clone());
    let gh_user = args.gh_user.clone().or_else(|| config.git.gh_user.clone());
    if branch == target {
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
    let push_branch = match &args.push_branch {
        Some(name) => {
            validate_push_branch(&git, &repo, name, &branch, config.remote.is_some())?;
            Some(name.clone()).filter(|name| *name != target)
        }
        None => None,
    };
    let hold_ttl = if args.hold {
        let secs = args.hold_timeout.unwrap_or(DEFAULT_HOLD_SECS);
        if secs == 0 || secs > MAX_HOLD_SECS {
            return Err(CliError::new(
                format!(
                    "--hold-timeout must be between 1 and {MAX_HOLD_SECS} seconds (got {secs})"
                ),
                format!(
                    "pass a value in 1..={MAX_HOLD_SECS}, or omit --hold-timeout for the {DEFAULT_HOLD_SECS}s default"
                ),
            ));
        }
        Some(secs)
    } else {
        None
    };
    let frozen = envs::freeze(&config.env.pass);
    let proposal = Ticket {
        version: if push_branch.is_some() {
            PUSH_BRANCH_TICKET_VERSION
        } else if hold_ttl.is_some() {
            HOLD_TICKET_VERSION
        } else {
            TICKET_VERSION
        },
        id: String::new(),
        seq: 0,
        created_at: crate::now(),
        updated_at: crate::now(),
        branch: branch.clone(),
        pinned: pinned.clone(),
        target,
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
        hold_ttl,
        hold_until: None,
        hold_until_ms: None,
        hold_decision: None,
        hold_relinquished: false,
        hold_resumed: false,
        target_override: args.target.is_some(),
        gh_user,
        push_branch,
    };
    let admitted =
        store.with_queue_lock(|| admit(&store, &git, &repo, proposal, &frozen.secret))?;
    let (ticket, attached, active_hold) = match admitted {
        Admitted::Conflict(error) => return Err(error),
        Admitted::Accepted {
            ticket,
            attached,
            active_hold,
        } => (ticket, attached, active_hold),
    };
    let id = &ticket.id;
    let status = if attached {
        if ticket.state == State::Holding {
            "is already holding"
        } else {
            "is already queued"
        }
    } else {
        "queued"
    };
    eprintln!(
        "wheelsdown: ticket {id} {status} ({branch} at {})",
        short(&pinned)
    );
    eprintln!("wheelsdown: if this call is interrupted, reattach with: wheelsdown wait {id}");
    let initial_blocked_by = active_hold.as_deref().map(|holder| {
        eprintln!("wheelsdown: {id}: {}", report::hold_wait_notice(holder));
        holder.id.clone()
    });
    worker::kick(&repo, &store)?;
    observe(
        &repo,
        &store,
        id,
        &args.observe,
        true,
        false,
        initial_blocked_by,
    )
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
    let pending = !is_settled(&found, crate::now_ms());
    worker::kick(&repo, &store)?;
    observe(&repo, &store, id, args, pending, false, None)
}

/// `confirm <id>`: atomically confirm a holding ticket so it lands immediately.
pub fn confirm(
    id: &str,
    args: &ObserveArgs,
    until_local: bool,
    gh_user: Option<&str>,
) -> Result<i32, CliError> {
    if let Some(user) = gh_user {
        validate_gh_user(user).map_err(|error| {
            CliError::new(
                format!("{error:#}"),
                "pass a valid account name (`user` or `user@hostname`) to --gh-user",
            )
        })?;
    }
    decide_hold(id, HoldDecision::Confirmed, args, until_local, gh_user)
}

/// `cancel <id>`: atomically release a holding ticket without moving the target.
pub fn cancel(id: &str, args: &ObserveArgs) -> Result<i32, CliError> {
    decide_hold(id, HoldDecision::Cancelled, args, false, None)
}

enum HoldAction {
    Print(Box<Ticket>),
    Observe { notice: Option<String> },
}

fn decide_hold(
    id: &str,
    requested: HoldDecision,
    args: &ObserveArgs,
    until_local: bool,
    gh_user: Option<&str>,
) -> Result<i32, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let repo = Repo::discover(&cwd)?;
    let store = Store::open(repo.state())?;
    let outcome = store.with_queue_lock(|| -> anyhow::Result<Result<HoldAction, CliError>> {
        let mut ticket = match store.find(id) {
            Ok(ticket) => ticket,
            Err(error) => {
                return Ok(Err(CliError::new(
                    format!("{error:#}"),
                    "run `wheelsdown status` to list tickets",
                )));
            }
        };
        let now = crate::now();
        let now_ms = crate::now_ms();
        match (ticket.state, ticket.hold_decision) {
            (_, Some(existing)) if existing == requested => {
                if ticket.is_terminal() || ticket.state == State::NeedsResume {
                    Ok(Ok(HoldAction::Print(Box::new(ticket))))
                } else {
                    Ok(Ok(HoldAction::Observe { notice: None }))
                }
            }
            (_, Some(HoldDecision::Cancelled | HoldDecision::Expired)) => {
                if ticket.is_terminal() {
                    Ok(Ok(HoldAction::Print(Box::new(ticket))))
                } else {
                    Ok(Ok(HoldAction::Observe { notice: None }))
                }
            }
            (_, Some(HoldDecision::Confirmed)) if requested == HoldDecision::Cancelled => {
                Ok(Err(CliError::new(
                    format!("ticket {id} was already confirmed and cannot be cancelled"),
                    format!("follow it with `wheelsdown wait {id}`"),
                )))
            }
            (State::Holding, None) => {
                let winner = if ticket.is_hold_expired(now_ms) {
                    HoldDecision::Expired
                } else {
                    requested
                };
                ticket.hold_decision = Some(winner);
                if winner == HoldDecision::Confirmed
                    && let Some(user) = gh_user
                {
                    ticket.gh_user = Some(user.to_string());
                }
                ticket.state = State::Queued;
                ticket.message = None;
                ticket.fix = None;
                ticket.updated_at = now;
                store.save(&ticket)?;
                store.clear_hold_pointer(Some(&ticket.id));
                let notice = match winner {
                    HoldDecision::Confirmed => Some(format!(
                        "wheelsdown: ticket {id} confirmed; landing (reattach with: wheelsdown wait {id})"
                    )),
                    HoldDecision::Cancelled => Some(format!(
                        "wheelsdown: ticket {id} cancelled; releasing the queue"
                    )),
                    HoldDecision::Expired => Some(format!(
                        "wheelsdown: ticket {id} already expired; releasing the queue"
                    )),
                };
                Ok(Ok(HoldAction::Observe { notice }))
            }
            (State::Queued | State::Running, None)
                if requested == HoldDecision::Confirmed && ticket.hold_ttl.is_some() =>
            {
                Ok(Err(CliError::new(
                    format!(
                        "ticket {id} is still {} and has not entered hold yet",
                        ticket.phase.name()
                    ),
                    format!("wait for checks to pass with `wheelsdown wait {id}`, then confirm"),
                )))
            }
            _ => {
                let verb = match requested {
                    HoldDecision::Confirmed => "confirmed",
                    HoldDecision::Cancelled => "cancelled",
                    HoldDecision::Expired => "expired",
                };
                Ok(Err(CliError::new(
                    format!("ticket {id} is not holding"),
                    format!(
                        "only a ticket in `holding` state can be {verb}; run `wheelsdown status` to list tickets"
                    ),
                )))
            }
        }
    })?;
    match outcome? {
        HoldAction::Print(ticket) => Ok(report::print_ticket(&ticket, args.json)),
        HoldAction::Observe { notice } => {
            if let Some(line) = notice {
                eprintln!("{line}");
            }
            worker::kick(&repo, &store)?;
            observe(&repo, &store, id, args, true, until_local, None)
        }
    }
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
pub fn requeue(
    id: &str,
    again: Again,
    args: &ObserveArgs,
    gh_user: Option<&str>,
) -> Result<i32, CliError> {
    if let Some(user) = gh_user {
        validate_gh_user(user).map_err(|error| {
            CliError::new(
                format!("{error:#}"),
                "pass a valid account name (`user` or `user@hostname`) to --gh-user",
            )
        })?;
    }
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
        .with_queue_lock(|| prepare_requeue(&store, id, again, gh_user))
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
    observe(&repo, &store, id, args, true, false, None)
}

/// Re-queues the ticket, or returns it unchanged when there is nothing to do.
fn prepare_requeue(
    store: &Store,
    id: &str,
    again: Again,
    gh_user: Option<&str>,
) -> anyhow::Result<Option<Ticket>> {
    let mut ticket = store.find(id)?;
    if ticket.state == State::Holding {
        anyhow::bail!(
            "ticket {id} is holding; run `wheelsdown confirm {id}` to land it or `wheelsdown cancel {id}` to release it"
        );
    }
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
    if again == Again::Resume && ticket.hold_decision.is_some() {
        ticket.hold_relinquished = true;
        ticket.hold_resumed = true;
    }
    if again == Again::Resume
        && let Some(user) = gh_user
    {
        ticket.gh_user = Some(user.to_string());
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

/// `--push-branch` must name a valid branch other than the one landed (cleanup deletes that
/// remote branch), and needs a remote to push to.
fn validate_push_branch(
    git: &Git,
    repo: &Repo,
    name: &str,
    branch: &str,
    has_remote: bool,
) -> Result<(), CliError> {
    let fix = "pass a branch name such as `wip` to --push-branch";
    let full = format!("refs/heads/{name}");
    if name.trim().is_empty()
        || !git
            .raw(&repo.common, &["check-ref-format", &full])?
            .success()
    {
        return Err(CliError::new(
            format!("--push-branch `{name}` is not a valid branch name"),
            fix,
        ));
    }
    if name == branch {
        return Err(CliError::new(
            format!("--push-branch `{name}` is the branch being landed"),
            "push to another branch: cleanup deletes the landed branch on the remote",
        ));
    }
    if !has_remote {
        return Err(CliError::new(
            "--push-branch needs a remote, and wheelsdown.toml sets none",
            "set `remote` in wheelsdown.toml, or drop --push-branch",
        ));
    }
    Ok(())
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
    target_override: Option<&str>,
) -> Result<Config, CliError> {
    let fix = "fix wheelsdown.toml through a commit on the target";
    let mut found = None;
    if let Some(target_branch) = target_override
        && let Some(oid) = git.resolve(&repo.common, &format!("refs/heads/{target_branch}"))?
    {
        found = Config::at_commit(git, &repo.main, &oid)
            .map_err(|error| CliError::new(format!("{error:#}"), fix))?;
    }
    if found.is_none()
        && let Some(head) = git.resolve(&repo.main, "HEAD")?
    {
        found = Config::at_commit(git, &repo.main, &head)
            .map_err(|error| CliError::new(format!("{error:#}"), fix))?;
    }
    if found.is_none() && bootstrap {
        found = Config::at_commit(git, &repo.main, pinned)
            .map_err(|error| CliError::new(format!("{error:#}"), fix))?;
    }
    Ok(found.unwrap_or_default())
}

enum Admitted {
    Accepted {
        ticket: Box<Ticket>,
        attached: bool,
        active_hold: Option<Box<Ticket>>,
    },
    Conflict(CliError),
}

/// Attaches to a pending ticket with the same intent, or records a new one. Runs under the
/// queue lock.
fn admit(
    store: &Store,
    git: &Git,
    repo: &Repo,
    mut ticket: Ticket,
    secret: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<Admitted> {
    let tickets = store.list()?;
    let now_ms = crate::now_ms();
    let active_hold = tickets
        .iter()
        .find(|existing| {
            existing.state == State::Holding
                && existing.hold_decision.is_none()
                && !existing.is_hold_expired(now_ms)
        })
        .cloned();
    // Check same-branch/SHA hold conflict BEFORE deduplication so a plain `land` cannot
    // reattach to an ordinary ticket that was queued before the hold became active.
    if ticket.hold_ttl.is_none()
        && let Some(holder) = &active_hold
        && holder.branch == ticket.branch
        && holder.pinned == ticket.pinned
        && holder.target == ticket.target
    {
        return Ok(Admitted::Conflict(CliError::new(
            format!(
                "ticket {} is already holding `{}` at {}",
                holder.id,
                holder.branch,
                short(&holder.pinned)
            ),
            format!(
                "run `wheelsdown confirm {}` to land it, or `wheelsdown cancel {}` to release the hold",
                holder.id, holder.id
            ),
        )));
    }
    if let Some(existing) = tickets
        .iter()
        .find(|existing| !existing.is_terminal() && existing.same_intent(&ticket))
    {
        let blocked = active_hold.filter(|holder| holder.id != existing.id);
        return Ok(Admitted::Accepted {
            ticket: Box::new(existing.clone()),
            attached: true,
            active_hold: blocked.map(Box::new),
        });
    }
    ticket.seq = tickets.last().map_or(1, |last| last.seq + 1);
    ticket.id = new_id(&ticket, |id| tickets.iter().any(|other| other.id == id));
    let pin = format!("refs/wheelsdown/tickets/{}", ticket.id);
    git.run(&repo.common, &["update-ref", &pin, &ticket.pinned, ""])?;
    if !secret.is_empty() {
        store.write_sidecar(&ticket.id, secret)?;
    }
    store.save(&ticket)?;
    Ok(Admitted::Accepted {
        ticket: Box::new(ticket),
        attached: false,
        active_hold: active_hold.map(Box::new),
    })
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

fn is_settled(ticket: &Ticket, now_ms: u64) -> bool {
    ticket.is_terminal()
        || ticket.state == State::NeedsResume
        || (ticket.state == State::Holding
            && ticket.hold_decision.is_none()
            && !ticket.is_hold_expired(now_ms))
}

/// Follows a ticket until it is terminal, parked or holding, or the observer is told to detach.
fn observe(
    repo: &Repo,
    store: &Store,
    id: &str,
    args: &ObserveArgs,
    pending_at_start: bool,
    until_local: bool,
    initial_blocked_by: Option<String>,
) -> Result<i32, CliError> {
    let started = Instant::now();
    let limit = args.wait_timeout.map(Duration::from_secs);
    let mut last_phase = None;
    let mut last_attempt = 0;
    let mut last_reused = None;
    let mut last_blocked_by = initial_blocked_by;
    let mut last_kick = Instant::now();
    loop {
        let ticket = store.find(id)?;
        let now_ms = crate::now_ms();
        let settled = is_settled(&ticket, now_ms);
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
        let blocked_by = if !settled && ticket.state == State::Queued {
            store
                .active_hold()?
                .filter(|holder| holder.id != ticket.id && !holder.is_hold_expired(now_ms))
        } else {
            None
        };
        if let Some(holder) = &blocked_by {
            if last_blocked_by.as_deref() != Some(holder.id.as_str()) {
                eprintln!("wheelsdown: {id}: {}", report::hold_wait_notice(holder));
                last_blocked_by = Some(holder.id.clone());
            }
        } else if !settled && ticket.state == State::Queued {
            last_blocked_by = None;
        }
        if settled || detached {
            return Ok(report::print_ticket_with_hold(
                &ticket,
                blocked_by.as_ref(),
                args.json,
            ));
        }
        if until_local && ticket.landed.is_some() && ticket.phase >= Phase::LandedLocal {
            return Ok(report::print_local_landed(&ticket, args.json));
        }
        if last_phase != Some(ticket.phase) {
            eprintln!("wheelsdown: {id}: {}", ticket.phase.name());
            last_phase = Some(ticket.phase);
        }
        if last_kick.elapsed() >= REKICK {
            worker::kick(repo, store)?;
            last_kick = Instant::now();
        }
        let poll = if started.elapsed() < FAST_POLL_WINDOW {
            FAST_POLL
        } else {
            POLL
        };
        thread::sleep(poll);
    }
}
