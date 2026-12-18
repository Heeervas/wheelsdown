//! Results for people (text) and agents (one JSON object), and the exit codes.

use crate::config::short;
use crate::ticket::{CleanupReport, Mode, Outcome, State, Ticket};
use serde_json::{Value, json};

pub const EXIT_PENDING: i32 = 3;
pub const EXIT_ERROR: i32 = 2;

/// A failure before or outside a ticket. Every one carries a `fix`.
#[derive(Debug)]
pub struct CliError {
    pub message: String,
    pub fix: String,
}

impl CliError {
    pub fn new(message: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            fix: fix.into(),
        }
    }
}

impl From<anyhow::Error> for CliError {
    fn from(error: anyhow::Error) -> Self {
        CliError::new(
            format!("{error:#}"),
            "fix the problem above, then run the command again",
        )
    }
}

pub fn print_error(error: &CliError, as_json: bool) -> i32 {
    let message = crate::redact::urls(&error.message);
    let fix = crate::redact::urls(&error.fix);
    let error = CliError { message, fix };
    if as_json {
        let object = json!({
            "outcome": "error",
            "error": error.message,
            "message": error.message,
            "fix": error.fix,
        });
        println!("{object}");
    } else {
        eprintln!("wheelsdown: error: {}", error.message);
        eprintln!("fix: {}", error.fix);
    }
    EXIT_ERROR
}

fn outcome_name(ticket: &Ticket) -> &'static str {
    match (ticket.state, ticket.outcome) {
        (State::Holding, _) => "holding",
        (State::NeedsResume, _) => "needs_resume",
        (State::Done, Some(Outcome::Landed)) => "landed",
        (State::Done, Some(Outcome::Checked)) => "checked",
        (State::Done, Some(Outcome::Refused)) => "refused",
        (State::Done, Some(Outcome::Cancelled)) => "cancelled",
        (State::Done, Some(Outcome::Expired)) => "expired",
        (State::Done, Some(Outcome::Error)) => "error",
        (State::Done, Some(Outcome::PushPending)) => "push_pending",
        (State::Done, Some(Outcome::PushUnconfirmed)) => "push_unconfirmed",
        _ => "pending",
    }
}

pub fn exit_code(ticket: &Ticket) -> i32 {
    match (ticket.state, ticket.outcome) {
        (State::Done, Some(outcome)) => outcome.exit_code(),
        _ => EXIT_PENDING,
    }
}

/// The command that continues a non-terminal ticket. `State::Holding` intentionally returns
/// `None` so callers following `again` on exit 3 never confirm a hold automatically.
fn again(ticket: &Ticket) -> Option<String> {
    match ticket.state {
        State::Holding => None,
        State::NeedsResume => Some(format!("wheelsdown resume {}", ticket.id)),
        State::Queued | State::Running => Some(format!("wheelsdown wait {}", ticket.id)),
        State::Done => match ticket.outcome {
            Some(Outcome::PushPending | Outcome::PushUnconfirmed) => {
                Some(format!("wheelsdown resume {}", ticket.id))
            }
            _ => None,
        },
    }
}

fn confirm_command(ticket: &Ticket) -> Option<String> {
    if ticket.state == State::Holding && ticket.hold_decision.is_none() {
        Some(format!("wheelsdown confirm {}", ticket.id))
    } else {
        None
    }
}

fn cancel_command(ticket: &Ticket) -> Option<String> {
    if ticket.state == State::Holding && ticket.hold_decision.is_none() {
        Some(format!("wheelsdown cancel {}", ticket.id))
    } else {
        None
    }
}

pub fn hold_summary_json(holder: &Ticket, now_ms: u64) -> Value {
    json!({
        "id": holder.id,
        "branch": holder.branch,
        "hold_until": holder.hold_until,
        "remaining_secs": holder.hold_remaining_secs(now_ms).unwrap_or(0),
    })
}

pub fn hold_wait_notice(holder: &Ticket) -> String {
    let remaining = holder.hold_remaining_secs(crate::now_ms()).unwrap_or(0);
    format!(
        "waiting for hold on {} (`{}`, up to {remaining}s left; wait for it to confirm, cancel or expire)",
        holder.id, holder.branch
    )
}

pub fn ticket_json(ticket: &Ticket) -> Value {
    ticket_json_with_hold(ticket, None)
}

pub fn ticket_json_with_hold(ticket: &Ticket, blocked_by: Option<&Ticket>) -> Value {
    let now_ms = crate::now_ms();
    json!({
        "id": ticket.id,
        "mode": ticket.mode,
        "outcome": outcome_name(ticket),
        "state": ticket.state,
        "phase": ticket.phase,
        "branch": ticket.branch,
        "target": ticket.target,
        "push_branch": ticket.delivery_branch(),
        "remote": ticket.remote,
        "note": ticket.note,
        "pinned": ticket.pinned,
        "candidate": ticket.candidate,
        "landed": ticket.landed,
        "comparison_base": ticket.comparison_base,
        "integration_base": ticket.integration_base,
        "remote_base": ticket.remote_base,
        "attempts": ticket.attempts,
        "checks_reused": ticket.checks_reused_from.is_some(),
        "reused_from": ticket.checks_reused_from,
        "reused_candidate": ticket.reused_candidate,
        "flaky": ticket.flaky,
        "worker_pid": ticket.worker_pid,
        "cleanup": ticket.cleanup,
        "failure": ticket.failure,
        "message": ticket.message,
        "fix": ticket.fix,
        "again": again(ticket),
        "hold_ttl": ticket.hold_ttl,
        "hold_until": ticket.hold_until,
        "hold_remaining_secs": ticket.hold_remaining_secs(now_ms),
        "hold_decision": ticket.hold_decision,
        "confirm": confirm_command(ticket),
        "cancel": cancel_command(ticket),
        "blocked_by": blocked_by.map(|holder| hold_summary_json(holder, now_ms)),
    })
}

/// Prints the ticket's result (or pending state) and returns the exit code.
pub fn print_ticket(ticket: &Ticket, as_json: bool) -> i32 {
    print_ticket_with_hold(ticket, None, as_json)
}

pub fn print_ticket_with_hold(ticket: &Ticket, blocked_by: Option<&Ticket>, as_json: bool) -> i32 {
    if as_json {
        println!("{}", ticket_json_with_hold(ticket, blocked_by));
    } else {
        print!("{}", ticket_text(ticket, blocked_by));
    }
    exit_code(ticket)
}

/// Prints a ticket whose local target has already advanced (`--until-local`) while remote
/// delivery continues in the detached worker. Exits 0 so a stopped service can restart at once.
pub fn print_local_landed(ticket: &Ticket, as_json: bool) -> i32 {
    if as_json {
        let mut object = ticket_json_with_hold(ticket, None);
        if let Some(map) = object.as_object_mut() {
            map.insert("outcome".to_string(), json!("landed_local"));
        }
        println!("{object}");
    } else {
        let landed = short(ticket.landed.as_deref().unwrap_or_default());
        println!(
            "landed locally (ticket {}): `{}` on `{}` at {} (delivery continues in background)",
            ticket.id, ticket.branch, ticket.target, landed
        );
        if let Some(command) = again(ticket) {
            println!("next: {command}");
        }
    }
    0
}

fn ticket_text(ticket: &Ticket, blocked_by: Option<&Ticket>) -> String {
    let mut text = String::new();
    let id = &ticket.id;
    let now_ms = crate::now_ms();
    let message = ticket.message.clone().unwrap_or_default();
    match outcome_name(ticket) {
        "pending" => text.push_str(&format!(
            "ticket {id} is still {} (the land continues)\n",
            ticket.phase.name()
        )),
        "holding" => {
            let remaining = ticket.hold_remaining_secs(now_ms).unwrap_or(0);
            let detail = if remaining == 0 {
                "hold expired; waiting for worker".to_string()
            } else {
                format!("queue held, up to {remaining}s left")
            };
            text.push_str(&format!(
                "holding (ticket {id}): checks passed on candidate {} ({detail})\n",
                short(ticket.candidate.as_deref().unwrap_or_default())
            ));
        }
        "checked" => text.push_str(&format!(
            "checks passed on candidate {} (ticket {id})\n",
            short(ticket.candidate.as_deref().unwrap_or_default())
        )),
        name => text.push_str(&format!("{name} (ticket {id}): {message}\n")),
    }
    if outcome_name(ticket) == "pending"
        && let Some(holder) = blocked_by
    {
        let remaining = holder.hold_remaining_secs(now_ms).unwrap_or(0);
        text.push_str(&format!(
            "waiting: queue held by {} (`{}`, up to {remaining}s left)\n",
            holder.id, holder.branch
        ));
    }
    if let Some(failure) = &ticket.failure {
        let code = failure
            .exit_code
            .map_or("no exit code".to_string(), |code| format!("exit {code}"));
        text.push_str(&format!(
            "check `{}` failed ({code}); log: {}\n",
            failure.check, failure.log
        ));
        for line in &failure.last_lines {
            text.push_str(&format!("  | {line}\n"));
        }
        text.push_str(&format!("repro: {}\n", failure.repro));
    }
    if let Some(cleanup) = &ticket.cleanup {
        text.push_str(&cleanup_text(cleanup));
    }
    if ticket.mode == Mode::Land && ticket.flaky {
        text.push_str("note: a check passed only on its retry (flaky)\n");
    }
    if let Some(note) = reintegration_note(ticket) {
        text.push_str(&format!("note: {note}\n"));
    }
    if ticket.reused_candidate.is_some() {
        text.push_str(&format!("note: {}\n", reused_text(ticket)));
    }
    if let Some(cmd) = confirm_command(ticket) {
        text.push_str(&format!("confirm: {cmd}\n"));
    }
    if let Some(cmd) = cancel_command(ticket) {
        text.push_str(&format!("cancel: {cmd}\n"));
    }
    if let Some(fix) = &ticket.fix {
        text.push_str(&format!("fix: {fix}\n"));
    } else if let Some(command) = again(ticket) {
        text.push_str(&format!("next: {command}\n"));
    } else if let Some(step) = cleanup_next(ticket) {
        text.push_str(&format!("next: {step}\n"));
    }
    text
}

/// Says that the target moved outside the queue after the checks passed, so wheelsdown
/// integrated again (each later attempt starts only after that).
fn reintegration_note(ticket: &Ticket) -> Option<String> {
    let moves = ticket.attempts.checked_sub(1).filter(|moves| *moves > 0)?;
    if outcome_name(ticket) == "pending" {
        return None;
    }
    let target = &ticket.target;
    let times = if moves == 1 {
        "once".to_string()
    } else {
        format!("{moves} times")
    };
    let reused = if ticket.reused_candidate.is_some() {
        " and reused the passing result (see below)"
    } else {
        ""
    };
    Some(format!(
        "`{target}` moved outside the queue {times} after the checks passed (usually a commit \
         to `{target}` while a land runs), so wheelsdown integrated again{reused}"
    ))
}

/// Where reused checks ran when that was another integration than the candidate.
pub fn reused_text(ticket: &Ticket) -> String {
    let ran_on = short(ticket.reused_candidate.as_deref().unwrap_or_default());
    let from = ticket.checks_reused_from.as_deref().unwrap_or_default();
    format!(
        "reusing the checks that passed on {ran_on} (ticket {from}): `{}` changed since only \
         in `[receipts] irrelevant_paths`",
        ticket.target
    )
}

/// What to do when a verified landing kept its slice for a reason other than `--keep`.
fn cleanup_next(ticket: &Ticket) -> Option<String> {
    let cleanup = ticket.cleanup.as_ref()?;
    let kept: Vec<&str> = [&cleanup.worktree, &cleanup.branch, &cleanup.remote_branch]
        .iter()
        .filter(|resource| resource.status == "kept" && resource.reason != "--keep")
        .map(|resource| resource.reason.as_str())
        .collect();
    if kept.is_empty() {
        return None;
    }
    let id = &ticket.id;
    // The wording of `dirty` in pipeline/cleanup.rs. A ticket keeps the config it landed
    // with, so `allow_ignored` helps only later landings.
    if kept
        .iter()
        .any(|reason| reason.contains("has an ignored file: "))
    {
        return Some(format!(
            "delete that ignored file, then run `wheelsdown cleanup {id}`; if such files are \
             always safe to delete, list their path in `[cleanup] allow_ignored` for later landings"
        ));
    }
    Some(format!(
        "resolve the reason above, then run `wheelsdown cleanup {id}`"
    ))
}

fn cleanup_text(cleanup: &CleanupReport) -> String {
    let rows = [
        ("worktree", &cleanup.worktree),
        ("branch", &cleanup.branch),
        ("remote branch", &cleanup.remote_branch),
    ];
    rows.iter()
        .map(|(name, resource)| format!("{name}: {} ({})\n", resource.status, resource.reason))
        .collect()
}
