//! wheelsdown: a local, account-free landing queue for Git.

mod admit;
mod checks;
mod config;
mod envs;
mod git;
mod guard;
mod init;
mod pipeline;
mod proc;
mod redact;
mod repo;
mod report;
mod scratch;
mod status;
mod store;
mod ticket;
mod worker;

use clap::{Parser, Subcommand};
use report::CliError;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "wheelsdown",
    version,
    about = "A local, account-free landing queue for Git"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Queue a branch and land it on the target.
    Land(admit::LandArgs),
    /// Attach to a ticket and print its result.
    Wait {
        id: String,
        #[command(flatten)]
        observe: admit::ObserveArgs,
    },
    /// Confirm a holding ticket so it lands immediately.
    Confirm {
        id: String,
        /// Return exit 0 as soon as the local target advances; delivery continues in background.
        #[arg(long, conflicts_with = "no_wait")]
        until_local: bool,
        /// Switch `gh` account (`user` or `user@hostname`) before network Git calls.
        #[arg(long, value_name = "USER")]
        gh_user: Option<String>,
        #[command(flatten)]
        observe: admit::ObserveArgs,
    },
    /// Release a holding ticket without moving the target.
    Cancel {
        id: String,
        #[command(flatten)]
        observe: admit::ObserveArgs,
    },
    /// Continue a landed-but-undelivered (exit 4) or parked ticket; reads the remote back first.
    Resume {
        id: String,
        /// Switch `gh` account (`user` or `user@hostname`) before network Git calls.
        #[arg(long, value_name = "USER")]
        gh_user: Option<String>,
        #[command(flatten)]
        observe: admit::ObserveArgs,
    },
    /// Resume cleanup from a recorded, verified landing.
    Cleanup {
        id: String,
        #[command(flatten)]
        observe: admit::ObserveArgs,
    },
    /// Queue, lock holder and recent results.
    Status {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Write a commented wheelsdown.toml template.
    Init,
    /// Manage the opt-in pre-push hook.
    Guard {
        #[arg(value_parser = ["install", "uninstall", "status"])]
        action: String,
    },
    /// Print the embedded agent skill.
    Skill,
    #[command(name = "__worker", hide = true)]
    Worker { common: PathBuf },
    #[command(name = "__detach", hide = true)]
    Detach { common: PathBuf },
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The agent skill shipped with this release.
const SKILL: &str = include_str!("../skills/wheelsdown/SKILL.md");

/// Invoked as `wt-land` (Worktrunk's `wt land`), the binary behaves as `wheelsdown land`.
fn arguments() -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let invoked_as = args
        .first()
        .and_then(|first| std::path::Path::new(first).file_name())
        .map(|name| name.to_string_lossy().to_string());
    if invoked_as.as_deref() == Some("wt-land") {
        args[0] = "wheelsdown".into();
        args.insert(1, "land".into());
    }
    args
}

/// Usage errors: clap's text, or one JSON object when `--json` was asked for.
fn usage_error(error: clap::Error, args: &[std::ffi::OsString]) -> ! {
    let informational = matches!(
        error.kind(),
        clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
    );
    let wants_json = args.iter().any(|arg| arg == "--json");
    if informational || !wants_json {
        error.exit();
    }
    let message = error.to_string();
    let first_line = message.lines().next().unwrap_or_default();
    let summary = first_line.trim_start_matches("error: ").to_string();
    let fix = CliError::new(
        summary,
        "run `wheelsdown --help` for the commands and options",
    );
    std::process::exit(report::print_error(&fix, true));
}

/// Background processes have no observer: report to their log and exit.
fn exit_background(outcome: anyhow::Result<()>) -> ! {
    if let Err(error) = outcome {
        eprintln!("wheelsdown worker: {error:#}");
        std::process::exit(report::EXIT_ERROR);
    }
    std::process::exit(0);
}

fn main() {
    let args = arguments();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => usage_error(error, &args),
    };
    let (result, as_json) = match &cli.command {
        Command::Land(args) => (admit::land(args), args.observe.json),
        Command::Wait { id, observe } => (admit::wait(id, observe), observe.json),
        Command::Confirm {
            id,
            until_local,
            gh_user,
            observe,
        } => (
            admit::confirm(id, observe, *until_local, gh_user.as_deref()),
            observe.json,
        ),
        Command::Cancel { id, observe } => (admit::cancel(id, observe), observe.json),
        Command::Resume {
            id,
            gh_user,
            observe,
        } => (
            admit::requeue(id, admit::Again::Resume, observe, gh_user.as_deref()),
            observe.json,
        ),
        Command::Cleanup { id, observe } => (
            admit::requeue(id, admit::Again::Cleanup, observe, None),
            observe.json,
        ),
        Command::Status { json, limit } => (status::status(*json, *limit), *json),
        Command::Init => (init::init(), false),
        Command::Guard { action } => (guard::guard(action), false),
        Command::Skill => {
            print!("{SKILL}");
            (Ok(0), false)
        }
        Command::Worker { common } => exit_background(worker::run(common)),
        Command::Detach { common } => exit_background(worker::detach(common)),
    };
    let code = match result {
        Ok(code) => code,
        Err(error) => report::print_error(&error, as_json),
    };
    std::process::exit(code);
}
