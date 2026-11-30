//! `wheelsdown status`: queue, run-lock holders and recent results.

use crate::config::short;
use crate::repo::Repo;
use crate::report::{self, CliError};
use crate::store::Store;
use serde_json::json;

pub fn status(as_json: bool, limit: usize) -> Result<i32, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let repo = Repo::discover(&cwd)?;
    let store = Store::open(repo.state())?;
    let tickets = store.list()?;
    let (done, open): (Vec<_>, Vec<_>) = tickets.iter().partition(|ticket| ticket.is_terminal());
    let recent: Vec<_> = done.iter().rev().take(limit).collect();
    let holders = store.lock_holders();

    if as_json {
        let object = json!({
            "queue": open.iter().map(|ticket| report::ticket_json(ticket)).collect::<Vec<_>>(),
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
    if open.is_empty() {
        println!("queue: empty");
    } else {
        println!("queue:");
    }
    for ticket in &open {
        println!(
            "  {}  {:<12} {} at {}",
            ticket.id,
            format!("{:?}", ticket.state).to_lowercase(),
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
