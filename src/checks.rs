//! Running the target's checks on the prepared candidate, and the no-stale-green guards.

use crate::config::{Check, Config};
use crate::proc::{self, Sink};
use crate::ticket::{Failure, Ticket};
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const TAIL_LINES: usize = 40;

pub enum Verdict {
    Passed { flaky: bool },
    Failed(Failure),
}

/// What a check sees: the allowlist, `env.pass` values and the frozen commit ids.
pub fn check_environment(
    ticket: &Ticket,
    config: &Config,
    secret: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env = ticket.env.clone();
    for name in &config.env.pass {
        if let Some(value) = secret.get(name) {
            env.insert(name.clone(), value.clone());
        }
    }
    let frozen = [
        ("WHEELSDOWN_BASE", &ticket.comparison_base),
        ("WHEELSDOWN_INTEGRATION_BASE", &ticket.integration_base),
        ("WHEELSDOWN_CANDIDATE", &ticket.candidate),
    ];
    for (name, value) in frozen {
        env.insert(name.to_string(), value.clone().unwrap_or_default());
    }
    env.insert("WHEELSDOWN_TIP".to_string(), ticket.pinned.clone());
    env.insert("WHEELSDOWN_TARGET".to_string(), ticket.target.clone());
    env
}

/// Runs every check in order in `scratch`; the first failure stops the run.
pub fn run_all(
    config: &Config,
    scratch: &Path,
    env: &BTreeMap<String, String>,
    logs: &Path,
) -> Result<Verdict> {
    fs::create_dir_all(logs)?;
    let mut flaky = false;
    for check in &config.checks {
        let log = logs.join(format!("{}.log", file_safe(&check.name)));
        let mut attempt = 0;
        loop {
            let finished = run_one(check, scratch, env, &log)?;
            if finished.success() {
                flaky |= attempt > 0;
                break;
            }
            if attempt < check.retries {
                attempt += 1;
                continue;
            }
            return Ok(Verdict::Failed(Failure {
                check: check.name.clone(),
                exit_code: finished.code(),
                timed_out: finished.timed_out,
                last_lines: tail(&log),
                log: log.to_string_lossy().to_string(),
                repro: repro(check, env),
            }));
        }
    }
    Ok(Verdict::Passed { flaky })
}

fn run_one(
    check: &Check,
    scratch: &Path,
    env: &BTreeMap<String, String>,
    log: &Path,
) -> Result<proc::Finished> {
    let file = File::create(log).with_context(|| format!("cannot create {}", log.display()))?;
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", &check.command])
        .env_clear()
        .envs(env)
        .current_dir(scratch);
    let timeout = Duration::from_secs(check.timeout);
    let mut finished = proc::run(&mut command, Sink::Log(file), Some(timeout))?;
    if finished.timed_out {
        let note = format!("\nwheelsdown: timed out after {}s\n", check.timeout);
        let _ = fs::OpenOptions::new()
            .append(true)
            .open(log)
            .and_then(|mut file| std::io::Write::write_all(&mut file, note.as_bytes()));
        finished.status = None;
    }
    Ok(finished)
}

fn tail(log: &Path) -> Vec<String> {
    let Ok(file) = File::open(log) else {
        return Vec::new();
    };
    let lines: Vec<String> = BufReader::new(file).lines().map_while(Result::ok).collect();
    let start = lines.len().saturating_sub(TAIL_LINES);
    lines[start..].to_vec()
}

/// A command that reruns the failed check on the kept candidate.
fn repro(check: &Check, env: &BTreeMap<String, String>) -> String {
    let get = |name: &str| env.get(name).cloned().unwrap_or_default();
    let candidate = get("WHEELSDOWN_CANDIDATE");
    let directory = format!("/tmp/wheelsdown-repro-{}", crate::config::short(&candidate));
    format!(
        "git worktree add --detach {directory} {candidate} && cd {directory} && \
         WHEELSDOWN_BASE={} WHEELSDOWN_INTEGRATION_BASE={} WHEELSDOWN_TIP={} \
         WHEELSDOWN_CANDIDATE={candidate} WHEELSDOWN_TARGET={} sh -c {}",
        get("WHEELSDOWN_BASE"),
        get("WHEELSDOWN_INTEGRATION_BASE"),
        get("WHEELSDOWN_TIP"),
        get("WHEELSDOWN_TARGET"),
        shell_quote(&check.command)
    )
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn file_safe(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Paths whose content may change a check result without changing the candidate:
/// `receipts.inputs` (with `~`) and every `checkout.links` source in the main worktree.
pub fn input_paths(config: &Config, main: &Path, home: Option<&str>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for input in &config.receipts.inputs {
        let expanded = match (input.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => Path::new(home).join(rest),
            _ => main.join(input),
        };
        paths.push(expanded);
    }
    for link in &config.checkout.links {
        paths.push(main.join(link));
    }
    paths
}

/// Content digest of the inputs: file bytes; for directories, a sorted walk of
/// relative path, size, mtime and mode. Missing paths are recorded as missing.
pub fn fingerprint(paths: &[PathBuf]) -> Result<String> {
    let mut hasher = Sha256::new();
    for path in paths {
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update([0]);
        match fs::metadata(path) {
            Err(_) => hasher.update(b"missing"),
            Ok(meta) if meta.is_dir() => walk(path, path, &mut hasher)?,
            Ok(_) => hasher.update(fs::read(path)?),
        }
        hasher.update([0]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn walk(root: &Path, directory: &Path, hasher: &mut Sha256) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<_>>()?;
    entries.sort();
    for entry in entries {
        let meta = fs::symlink_metadata(&entry)?;
        let relative = entry.strip_prefix(root).unwrap_or(&entry);
        let line = format!(
            "{}\0{}\0{}\0{}\n",
            relative.to_string_lossy(),
            meta.len(),
            meta.mtime_nsec() + meta.mtime() * 1_000_000_000,
            meta.mode()
        );
        hasher.update(line.as_bytes());
        if meta.is_dir() {
            walk(root, &entry, hasher)?;
        }
    }
    Ok(())
}
