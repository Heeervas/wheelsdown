//! One ticket from claim to terminal record: integrate, check, advance, push, prove.

use crate::checks::{self, Verdict};
use crate::config::{Config, short};
use crate::git::Git;
use crate::proc::Finished;
use crate::repo::Repo;
use crate::scratch;
use crate::store::Store;
use crate::ticket::{
    CleanupReport, DEFAULT_HOLD_SECS, Failure, HoldDecision, Mode, Outcome, Phase, State, Ticket,
};
use anyhow::Result;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

mod advance;
mod checking;
mod cleanup;
mod deliver;

pub use deliver::single_push_url;
mod integrate;
mod receipt;

/// How often a landing re-integrates because the target moved under it.
pub const MAX_INTEGRATIONS: u32 = 3;
/// Candidate refs kept for repro, besides tickets that still need them.
const KEEP_CANDIDATES: usize = 20;

/// Why a ticket stopped before its normal end.
pub enum Halt {
    /// Exit 1: conflict, failed checks, divergence, drift.
    Refused {
        message: String,
        failure: Option<Box<Failure>>,
        fix: Option<String>,
    },
    /// Exit 2: configuration or local error.
    Error {
        message: String,
        fix: Option<String>,
    },
    /// Parked until `wheelsdown resume <id>`; the queue moves on.
    Park(String),
    /// Checks passed on a `--hold` ticket; pause at the head of the queue until confirm/cancel/expiry.
    Hold,
    /// Exit 4 once the target has moved locally: delivery not proven.
    PushPending { message: String, unconfirmed: bool },
}

impl From<anyhow::Error> for Halt {
    fn from(error: anyhow::Error) -> Self {
        Halt::Error {
            message: format!("{error:#}"),
            fix: None,
        }
    }
}

fn refused(message: impl Into<String>, fix: Option<String>) -> Halt {
    Halt::Refused {
        message: message.into(),
        failure: None,
        fix,
    }
}

fn error(message: impl Into<String>, fix: impl Into<String>) -> Halt {
    Halt::Error {
        message: message.into(),
        fix: Some(fix.into()),
    }
}

type Step<T> = std::result::Result<T, Halt>;

enum Advance {
    Done,
    Moved,
}

enum Proof {
    Delivered,
    Absent(Option<String>),
    Unknown(String),
}

pub struct Job<'a> {
    store: &'a Store,
    repo: &'a Repo,
    ticket: Ticket,
    git: Git,
    secret: BTreeMap<String, String>,
    config: Option<Config>,
    /// Same-user processes the cleanup scan could not inspect.
    uninspectable: Vec<u32>,
}

/// Runs a claimed ticket to a terminal, parked or holding record.
pub fn process(store: &Store, repo: &Repo, ticket: Ticket) -> Result<()> {
    if matches!(
        ticket.hold_decision,
        Some(HoldDecision::Cancelled | HoldDecision::Expired)
    ) {
        return finalize_hold(store, repo, ticket);
    }
    let secret = match store.read_sidecar(&ticket.id)? {
        Some(values) => values,
        None if ticket.sidecar.is_empty() => BTreeMap::new(),
        None => {
            let names = ticket.sidecar.join(", ");
            let message = format!(
                "the frozen environment ({names}) is gone; run `wheelsdown resume {}` from a shell that has it",
                ticket.id
            );
            return Job::new(store, repo, ticket, BTreeMap::new()).finish(Err(Halt::Park(message)));
        }
    };
    let mut job = Job::new(store, repo, ticket, secret);
    let result = if job.ticket.phase == Phase::Queued {
        job.run()
    } else {
        job.recover()
    };
    job.finish(result)
}

/// Finalizes a cancelled or expired hold without needing the secret sidecar, touching user
/// branches, or deleting passing receipts.
pub fn finalize_hold(store: &Store, repo: &Repo, ticket: Ticket) -> Result<()> {
    let mut job = Job::new(store, repo, ticket, BTreeMap::new());
    let (outcome, message, fix) = match job.ticket.hold_decision {
        Some(HoldDecision::Cancelled) => (
            Outcome::Cancelled,
            "hold cancelled; queue released (passing receipt kept)".to_string(),
            format!("run `wheelsdown land {}` when ready", job.ticket.branch),
        ),
        _ => (
            Outcome::Expired,
            "hold expired; queue released (passing receipt kept)".to_string(),
            format!(
                "run `wheelsdown land {} --hold` for a fresh hold, or `wheelsdown land {}`",
                job.ticket.branch, job.ticket.branch
            ),
        ),
    };
    job.ticket.state = State::Done;
    job.ticket.outcome = Some(outcome);
    job.ticket.message = Some(message);
    job.ticket.fix = Some(fix);
    job.log(&format!(
        "{outcome:?}: {}",
        job.ticket.message.clone().unwrap_or_default()
    ));
    job.release_refs();
    job.redact_record();
    job.ticket.updated_at = crate::now();
    let ticket = &job.ticket;
    store.with_queue_lock(|| {
        store.save(ticket)?;
        store.clear_hold_pointer(Some(&ticket.id));
        store.remove_sidecar(&ticket.id);
        Ok(())
    })?;
    Ok(())
}

impl<'a> Job<'a> {
    fn new(
        store: &'a Store,
        repo: &'a Repo,
        ticket: Ticket,
        secret: BTreeMap<String, String>,
    ) -> Self {
        let mut env = ticket.env.clone();
        env.extend(ticket.git_env.clone());
        for name in crate::envs::NETWORK {
            if let Some(value) = secret.get(*name) {
                env.insert(name.to_string(), value.clone());
            }
        }
        let git = Git::new(env, Duration::from_secs(ticket.network_timeout))
            .with_gh_user(ticket.gh_user.clone());
        Job {
            store,
            repo,
            ticket,
            git,
            secret,
            config: None,
            uninspectable: Vec::new(),
        }
    }

    fn run(&mut self) -> Step<()> {
        let confirmed_hold = self.ticket.hold_decision == Some(HoldDecision::Confirmed);
        let fast_confirm = confirmed_hold && !self.ticket.hold_resumed;
        let wants_hold = self.ticket.hold_ttl.is_some() && !confirmed_hold;
        let mut attempt = 0;
        loop {
            attempt += 1;
            self.ticket.attempts = attempt;
            self.integrate()?;
            if fast_confirm {
                if self.ticket.checks_reused_from.is_none() {
                    return Err(refused(
                        "cannot confirm hold without rerunning checks: the target or check inputs changed since the hold started",
                        Some(format!(
                            "restart any stopped service, then run `wheelsdown land {} --hold` for a fresh check",
                            self.ticket.branch
                        )),
                    ));
                }
            } else if self.ticket.checks_reused_from.is_none() {
                self.checks_without_drift()?;
                self.record_receipt()?;
            }
            if wants_hold {
                if self.ticket.flaky {
                    return Err(refused(
                        "checks passed only on retry (flaky), so no reusable receipt was recorded; cannot hold the queue for a fast confirm",
                        Some(format!(
                            "land without --hold (`wheelsdown land {}`), or stabilize the flaky check first",
                            self.ticket.branch
                        )),
                    ));
                }
                if self.ticket.receipt_key.is_none() {
                    return Err(refused(
                        "check inputs could not be observed, so no reusable receipt was recorded; cannot hold the queue for a fast confirm",
                        Some(format!(
                            "fix unobservable [receipts] inputs or [checkout] links, or land without --hold (`wheelsdown land {}`)",
                            self.ticket.branch
                        )),
                    ));
                }
            }
            self.set_phase(Phase::Checked)?;
            if self.ticket.mode == Mode::Check {
                return Ok(());
            }
            if wants_hold {
                return Err(Halt::Hold);
            }
            match self.advance()? {
                Advance::Done => break,
                Advance::Moved if attempt < MAX_INTEGRATIONS => {
                    self.log("target moved during the landing; integrating again");
                }
                Advance::Moved => {
                    return Err(refused(
                        format!(
                            "{} moved during each of {MAX_INTEGRATIONS} attempts",
                            self.ticket.target
                        ),
                        Some("land again when the target is quieter".to_string()),
                    ));
                }
            }
        }
        self.ticket.landed = self.ticket.candidate.clone();
        self.set_phase(Phase::LandedLocal)?;
        self.after_landing(false)
    }

    /// Delivery (unless already verified), then cleanup.
    fn after_landing(&mut self, readback_first: bool) -> Step<()> {
        if self.ticket.phase < Phase::Verified {
            if self.ticket.remote.is_some() {
                self.deliver(readback_first)?;
            } else {
                self.set_phase(Phase::Verified)?;
            }
        }
        self.cleanup()
    }

    /// Continues a ticket whose worker died (or that `resume`/`cleanup` re-queued) from what
    /// Git shows: a target containing the candidate counts as advanced, a remote that has it
    /// counts as pushed. Check-only tickets and tickets that cannot have moved the target
    /// start over; that is safe because no effect happened yet.
    fn recover(&mut self) -> Step<()> {
        self.log(&format!("recovering from `{}`", self.ticket.phase.name()));
        let may_have_written =
            self.ticket.phase >= Phase::Advancing || self.ticket.landed.is_some();
        if self.ticket.mode == Mode::Check || !may_have_written {
            return self.run();
        }
        if let Some(candidate) = self.ticket.candidate.clone() {
            let current = self.current_target()?;
            let advanced = self
                .git
                .is_ancestor(&self.repo.common, &candidate, &current)?;
            if advanced && self.ticket.landed.as_ref() != Some(&candidate) {
                self.log("the target already contains the candidate: advanced");
                self.ticket.landed = Some(candidate);
                if self.ticket.phase < Phase::LandedLocal {
                    self.set_phase(Phase::LandedLocal)?;
                }
            }
        }
        if self.ticket.landed.is_none() {
            // Not advanced: integrate again; a receipt hit revalidates the inputs.
            return self.run();
        }
        self.load_recorded_config()?;
        self.after_landing(true)
    }
    fn set_phase(&mut self, phase: Phase) -> Step<()> {
        self.ticket.phase = phase;
        self.log(phase.name());
        self.save()
    }

    fn save(&mut self) -> Step<()> {
        self.redact_record();
        self.ticket.updated_at = crate::now();
        let store = self.store;
        let ticket = &self.ticket;
        store.with_queue_lock(|| store.save(ticket))?;
        Ok(())
    }

    fn log(&self, message: &str) {
        let message = crate::redact::text(message, &self.secret_values());
        eprintln!("[{}] {}", self.ticket.id, message);
    }

    /// Values of the ticket's `env.pass` names: never printed or persisted.
    fn secret_values(&self) -> Vec<&str> {
        let names = self.ticket.all_pass_names();
        self.secret
            .iter()
            .filter(|(name, _)| names.contains(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// Replaces credentials in URLs and `env.pass` values in every text the record carries.
    fn redact_record(&mut self) {
        let secrets: Vec<String> = self.secret_values().into_iter().map(String::from).collect();
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let clean = |text: &mut String| *text = crate::redact::text(text, &secrets);
        let ticket = &mut self.ticket;
        ticket.message.iter_mut().for_each(clean);
        ticket.fix.iter_mut().for_each(clean);
        if let Some(failure) = ticket.failure.as_mut() {
            failure.last_lines.iter_mut().for_each(clean);
            clean(&mut failure.repro);
        }
        if let Some(report) = ticket.cleanup.as_mut() {
            for resource in [
                &mut report.worktree,
                &mut report.branch,
                &mut report.remote_branch,
            ] {
                clean(&mut resource.reason);
            }
        }
    }

    /// Writes the terminal (or parked) record and releases what only a live ticket needs.
    fn finish(mut self, result: Step<()>) -> Result<()> {
        let landed_locally = self.ticket.landed.is_some();
        let ticket = &mut self.ticket;
        ticket.state = State::Done;
        match result {
            Ok(()) => {
                if ticket.mode == Mode::Check {
                    ticket.outcome = Some(Outcome::Checked);
                    ticket.message = Some("checks passed on the candidate".to_string());
                } else {
                    ticket.outcome = Some(Outcome::Landed);
                    ticket.message = Some(landed_message(ticket));
                }
            }
            Err(Halt::Park(message)) => {
                ticket.state = State::NeedsResume;
                if ticket.hold_decision.is_some() {
                    ticket.hold_relinquished = true;
                }
                ticket.message = Some(message);
                ticket.fix = Some(format!("wheelsdown resume {}", ticket.id));
            }
            Err(Halt::Hold) => {
                let ttl = ticket.hold_ttl.unwrap_or(DEFAULT_HOLD_SECS);
                let deadline_ms = crate::now_ms().saturating_add(ttl.saturating_mul(1000));
                ticket.state = State::Holding;
                ticket.hold_relinquished = false;
                ticket.outcome = None;
                ticket.hold_until_ms = Some(deadline_ms);
                ticket.hold_until = Some(deadline_ms.div_ceil(1000));
                ticket.message = Some(format!(
                    "checks passed on candidate {}; holding the queue for {ttl}s",
                    short(ticket.candidate.as_deref().unwrap_or_default())
                ));
                ticket.fix = None;
            }
            // Delivery is proven; only cleanup stopped. Still a landing, never "push pending".
            Err(halt) if ticket.phase >= Phase::Verified => {
                let reason = halt_to_error(halt).to_string();
                ticket.outcome = Some(Outcome::Landed);
                ticket.message = Some(format!(
                    "{}; cleanup stopped: {reason}",
                    landed_message(ticket)
                ));
                ticket.cleanup = Some(CleanupReport::all_kept(&format!(
                    "cleanup stopped: {reason}"
                )));
                ticket.fix = Some(format!("wheelsdown cleanup {}", ticket.id));
            }
            Err(halt) if landed_locally => push_pending(ticket, halt),
            Err(Halt::Refused {
                message,
                failure,
                fix,
            }) => {
                ticket.outcome = Some(Outcome::Refused);
                ticket.message = Some(message);
                ticket.failure = failure.map(|failure| *failure);
                ticket.fix = fix;
            }
            Err(Halt::Error { message, fix }) => {
                ticket.outcome = Some(Outcome::Error);
                ticket.message = Some(message);
                let generic = "fix the problem above, then land again";
                ticket.fix = Some(fix.unwrap_or_else(|| generic.to_string()));
            }
            Err(Halt::PushPending { message, .. }) => {
                ticket.outcome = Some(Outcome::Error);
                ticket.message = Some(message);
                ticket.fix = Some("land again".to_string());
            }
        }
        let status_label = match (self.ticket.state, self.ticket.outcome) {
            (State::Holding, _) => "holding".to_string(),
            (_, Some(outcome)) => format!("{outcome:?}"),
            (_, None) => "needs resume".to_string(),
        };
        self.log(&format!(
            "{status_label}: {}",
            self.ticket.message.clone().unwrap_or_default()
        ));
        // Refs go first: an observer that sees the terminal record finds none left behind,
        // and a crash in between leaves a non-terminal ticket that recovery re-observes. The
        // sidecar goes only after the terminal record is saved, so a crash never turns a
        // finished effect into `needs_resume`; the next worker sweeps a sidecar left behind.
        let done = self.ticket.state == State::Done;
        if done {
            self.release_refs();
        }
        self.redact_record();
        self.ticket.updated_at = crate::now();
        let store = self.store;
        let ticket = &self.ticket;
        // One queue-lock section, so a `resume` cannot write a fresh sidecar in between.
        store.with_queue_lock(|| {
            store.save(ticket)?;
            if ticket.state == State::Holding {
                store.write_hold_pointer(&ticket.id)?;
            } else {
                store.clear_hold_pointer(Some(&ticket.id));
            }
            if done {
                store.remove_sidecar(&ticket.id);
            }
            Ok(())
        })?;
        Ok(())
    }

    fn release_refs(&self) {
        let cwd = &self.repo.common;
        let ticket_ref = format!("refs/wheelsdown/tickets/{}", self.ticket.id);
        let _ = self.git.raw(cwd, &["update-ref", "-d", &ticket_ref]);
        let _ = self.git.raw(cwd, &["update-ref", "-d", &self.fetch_ref()]);
        let _ = prune_candidates(self.store, &self.git, cwd);
    }
}

fn pending(message: impl Into<String>) -> Halt {
    Halt::PushPending {
        message: message.into(),
        unconfirmed: false,
    }
}

fn unconfirmed(message: impl Into<String>) -> Halt {
    Halt::PushPending {
        message: message.into(),
        unconfirmed: true,
    }
}

/// Any stop after the local target moved is "landed locally, push pending": same ticket, exit 4.
fn push_pending(ticket: &mut Ticket, halt: Halt) {
    let (reason, is_unconfirmed, failure) = match halt {
        Halt::PushPending {
            message,
            unconfirmed,
        } => (message, unconfirmed, None),
        Halt::Refused {
            message, failure, ..
        } => (message, false, failure),
        Halt::Error { message, .. } | Halt::Park(message) => (message, false, None),
        Halt::Hold => ("hold paused".to_string(), false, None),
    };
    let landed = ticket.landed.clone().unwrap_or_default();
    let remote = ticket.remote.clone().unwrap_or_default();
    ticket.outcome = Some(if is_unconfirmed {
        Outcome::PushUnconfirmed
    } else {
        Outcome::PushPending
    });
    let label = if is_unconfirmed {
        "push unconfirmed"
    } else {
        "push pending"
    };
    ticket.message = Some(format!(
        "landed locally at {} on `{}`; {label}: {reason}",
        short(&landed),
        ticket.target
    ));
    ticket.failure = failure.map(|failure| *failure);
    let resume = format!(
        "wheelsdown resume {} (by hand, only if the remote has not moved: git push {remote} {landed}:refs/heads/{})",
        ticket.id,
        ticket.delivery_branch()
    );
    ticket.fix = Some(if is_auth_failure(&reason) {
        let remote = crate::redact::urls(&remote);
        let home = ticket.env.get("HOME").map_or("unset", String::as_str);
        format!(
            "Git has no working credentials for `{remote}` in this ticket's environment (HOME={home}, which `resume` keeps): configure a credential helper or SSH key for that HOME; then {resume}"
        )
    } else {
        resume
    });
    ticket.cleanup = Some(CleanupReport::all_kept("delivery is not proven"));
}

fn landed_message(ticket: &Ticket) -> String {
    let landed = ticket.landed.clone().unwrap_or_default();
    let mut message = format!(
        "landed `{}` on `{}` at {}",
        ticket.branch,
        ticket.target,
        short(&landed)
    );
    if let Some(remote) = &ticket.remote {
        message.push_str(&format!(
            "; delivery to `{remote}/{}` verified",
            ticket.delivery_branch()
        ));
    }
    message
}

/// Test hook: `WHEELSDOWN_TEST_CRASH_AFTER=<point>` kills the worker right after an effect
/// and before its journal update, to prove recovery observes Git instead of the label.
fn crash_point(point: &str) {
    if std::env::var("WHEELSDOWN_TEST_CRASH_AFTER").as_deref() == Ok(point) {
        eprintln!("wheelsdown: test crash after {point}");
        std::process::exit(86);
    }
}

fn push_message(pushed: &Finished) -> String {
    let text = network_message(pushed);
    if text.is_empty() {
        return "the remote does not have the commit".to_string();
    }
    text
}

/// Git's wording when it has no way to authenticate; matched case-insensitively.
const AUTH_FAILURES: [&str; 9] = [
    "could not read username",
    "could not read password",
    "terminal prompts disabled",
    "authentication failed",
    "permission denied (publickey",
    "returned error: 403",
    "invalid username or password",
    "repository not found",
    "gh auth switch failed",
];

fn is_auth_failure(stderr: &str) -> bool {
    let lowered = stderr.to_lowercase();
    AUTH_FAILURES.iter().any(|needle| lowered.contains(needle))
}

/// The fix for a failed network read: missing credentials in the frozen environment are
/// not an unreachable remote, and saying so sends the agent the wrong way.
fn network_fix(ticket: &Ticket, remote: &str, finished: &Finished) -> String {
    let stderr = finished.stderr_text();
    if is_auth_failure(&stderr) {
        return credentials_fix(ticket, remote);
    }
    format!(
        "check that `{}` is reachable, then land again",
        crate::redact::urls(remote)
    )
}

fn credentials_fix(ticket: &Ticket, remote: &str) -> String {
    let remote = crate::redact::urls(remote);
    let home = ticket.env.get("HOME").map_or("unset", String::as_str);
    format!(
        "Git has no working credentials for `{remote}` in this environment (HOME={home}): configure a credential helper or SSH key for it, or land from a shell where `git ls-remote {remote}` works"
    )
}

fn network_message(finished: &Finished) -> String {
    let mut text = finished.stderr_text();
    if finished.timed_out {
        text = format!("timed out. {text}");
    }
    text
}

fn halt_to_error(halt: Halt) -> anyhow::Error {
    match halt {
        Halt::Error { message, .. }
        | Halt::Refused { message, .. }
        | Halt::Park(message)
        | Halt::PushPending { message, .. } => anyhow::anyhow!(message),
        Halt::Hold => anyhow::anyhow!("hold paused"),
    }
}

/// Keeps candidate refs for the last tickets and for any ticket that may still need its commit.
fn prune_candidates(store: &Store, git: &Git, cwd: &Path) -> Result<()> {
    let tickets = store.list()?;
    let mut keep: Vec<String> = tickets
        .iter()
        .rev()
        .take(KEEP_CANDIDATES)
        .map(|ticket| ticket.id.clone())
        .collect();
    for ticket in &tickets {
        let open = !ticket.is_terminal();
        let undelivered = matches!(
            ticket.outcome,
            Some(Outcome::PushPending | Outcome::PushUnconfirmed)
        );
        if open || undelivered {
            keep.push(ticket.id.clone());
        }
    }
    let refs = git.run(
        cwd,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/wheelsdown/candidates/",
        ],
    )?;
    for name in refs.lines() {
        let id = name.rsplit('/').next().unwrap_or_default();
        if !keep.iter().any(|kept| kept == id) {
            git.run(cwd, &["update-ref", "-d", name])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_credentials_are_told_apart_from_an_unreachable_remote() {
        let real =
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled";
        assert!(is_auth_failure(real));
        assert!(is_auth_failure("git@host: Permission denied (publickey)."));
        assert!(!is_auth_failure(
            "fatal: unable to access: Could not resolve host: github.com"
        ));
    }
}
