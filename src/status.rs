//! `wheelsdown status`: queue, run-lock holders and recent results.

use crate::config::short;
use crate::repo::Repo;
use crate::report::{self, CliError};
use crate::store::Store;
use crate::ticket::State;
use serde_json::json;

pub fn status(as_json: bool, limit: usize) -> Result<i32, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let repo = Repo::discover(&cwd)?;
    let store = Store::open(repo.state())?;
    let tickets = store.list()?;
    let (done, open): (Vec<_>, Vec<_>) = tickets.iter().partition(|ticket| ticket.is_terminal());
    let recent: Vec<_> = done.iter().rev().take(limit).collect();
    let holders = store.lock_holders();
    let now_ms = crate::now_ms();
    let active_hold = open
        .iter()
        .copied()
        .find(|ticket| ticket.state == State::Holding && ticket.hold_decision.is_none());

    if as_json {
        let queue: Vec<_> = open
            .iter()
            .map(|ticket| {
                let blocked = if ticket.state == State::Queued {
                    active_hold.filter(|holder| holder.id != ticket.id)
                } else {
                    None
                };
                report::ticket_json_with_hold(ticket, blocked)
            })
            .collect();
        let object = json!({
            "queue": queue,
            "hold": active_hold.map(|holder| report::hold_summary_json(holder, now_ms)),
            "lock_holders": holders,
            "recent": recent.iter().map(|ticket| report::ticket_json(ticket)).collect::<Vec<_>>(),
        });
        println!("{object}");
        return Ok(0);
    }

    if holders.is_empty() {
        println!("run lock: free");
    } else {
        let pids: Vec<String> = holders.iter().map(u32::to_string).collect();
        println!("run lock: held by pid {}", pids.join(", "));
    }
    if let Some(holder) = active_hold {
        if holder.is_hold_expired(now_ms) {
            println!(
                "hold: {} ({}, expired; waiting for worker)",
                holder.id, holder.branch
            );
        } else {
            let remaining = holder.hold_remaining_secs(now_ms).unwrap_or(0);
            println!(
                "hold: {} ({}, {remaining}s left; `wheelsdown confirm {}` or `wheelsdown cancel {}`)",
                holder.id, holder.branch, holder.id, holder.id
            );
        }
    }
    if open.is_empty() {
        println!("queue: empty");
    } else {
        println!("queue:");
    }
    for ticket in &open {
        let state = if ticket.state == State::Holding && ticket.hold_decision.is_none() {
            if ticket.is_hold_expired(now_ms) {
                "holding (exp)".to_string()
            } else {
                format!(
                    "holding ({}s)",
                    ticket.hold_remaining_secs(now_ms).unwrap_or(0)
                )
            }
        } else {
            format!("{:?}", ticket.state).to_lowercase()
        };
        println!(
            "  {}  {:<14} {} at {}",
            ticket.id,
            state,
            ticket.branch,
            short(&ticket.pinned)
        );
    }
    println!("recent:");
    for ticket in recent {
        let outcome = ticket.outcome.map_or("?".to_string(), |outcome| {
            format!("{outcome:?}").to_lowercase()
        });
        println!(
            "  {}  {:<16} {}  {}",
            ticket.id,
            outcome,
            ticket.branch,
            ticket.message.clone().unwrap_or_default()
        );
    }
    Ok(0)
}
