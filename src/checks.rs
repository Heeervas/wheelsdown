//! Running the target's checks on the prepared candidate, and the no-stale-green guards.

use crate::config::{Check, Config};
use crate::proc::{self, Sink};
use crate::ticket::{Failure, Ticket};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const TAIL_LINES: usize = 40;
/// At most this much of a failed log's end is read to show its last lines.
const TAIL_BYTES: u64 = 64 * 1024;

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
    let mut flaky = false;
    for (index, check) in config.checks.iter().enumerate() {
        // The position keeps names unique when two check names map to the same file name.
        let log = logs.join(format!("{:02}-{}.log", index + 1, file_safe(&check.name)));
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
                last_lines: tail(&log, secret_values(config, env)),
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
    let file = crate::store::private_log(log, true)?;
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

/// The last lines of a failed check's log, reading at most [`TAIL_BYTES`] from its end, with
/// `env.pass` values replaced.
fn tail(log: &Path, secrets: Vec<&str>) -> Vec<String> {
    let Ok(mut file) = File::open(log) else {
        return Vec::new();
    };
    let length = file.metadata().map_or(0, |meta| meta.len());
    let start = length.saturating_sub(TAIL_BYTES);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    if start > 0 && !lines.is_empty() {
        // The first line read is probably cut.
        lines.remove(0);
    }
    let first = lines.len().saturating_sub(TAIL_LINES);
    lines[first..]
        .iter()
        .map(|line| crate::redact::text(line, &secrets))
        .collect()
}

/// The `env.pass` values a check received.
fn secret_values<'a>(config: &Config, env: &'a BTreeMap<String, String>) -> Vec<&'a str> {
    config
        .env
        .pass
        .iter()
        .filter_map(|name| env.get(name).map(String::as_str))
        .collect()
}

/// A starting point for rerunning the failed check on the kept candidate. It does not recreate
/// `checkout.links` or `env.pass`, and says so in a trailing shell comment.
fn repro(check: &Check, env: &BTreeMap<String, String>) -> String {
    let get = |name: &str| env.get(name).cloned().unwrap_or_default();
    let candidate = get("WHEELSDOWN_CANDIDATE");
    // A private directory: a predictable path in a shared /tmp could be pre-created by
    // another user.
    format!(
        "d=$(mktemp -d) && git worktree add --detach \"$d\" {candidate} && cd \"$d\" && \
         WHEELSDOWN_BASE={} WHEELSDOWN_INTEGRATION_BASE={} WHEELSDOWN_TIP={} \
         WHEELSDOWN_CANDIDATE={candidate} WHEELSDOWN_TARGET={} sh -c {}  \
         # starting point: recreate checkout.links and set env.pass by hand",
        get("WHEELSDOWN_BASE"),
        get("WHEELSDOWN_INTEGRATION_BASE"),
        get("WHEELSDOWN_TIP"),
        shell_quote(&get("WHEELSDOWN_TARGET")),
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

/// Content digest of the inputs, or `None` when one cannot be observed (unknown coverage
/// means the checks run). Files contribute their bytes; directories a sorted walk of relative
/// path, size, mtime and mode. A symlink inside a walked directory that resolves inside it
/// contributes its link text (the target is walked anyway); one that leaves it contributes
/// its resolved target's path, size, mtime and mode when the target is a file; one that leads
/// to a directory outside it, or does not resolve, makes the inputs unobservable. Missing paths are recorded as missing.
pub fn fingerprint(paths: &[PathBuf]) -> Option<String> {
    let mut hasher = Sha256::new();
    for path in paths {
        hasher.update(path.to_string_lossy().as_bytes());
        hasher.update([0]);
        // A type tag (and a file's length) keeps a missing path, a file and a directory
        // listing from hashing alike.
        match fs::metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => hasher.update(b"M"),
            Err(_) => return None,
            Ok(meta) if meta.is_dir() => {
                hasher.update(b"D");
                let root = fs::canonicalize(path).ok()?;
                walk(&root, &root, &mut hasher).ok()?;
            }
            Ok(_) => {
                let content = fs::read(path).ok()?;
                hasher.update(b"F");
                hasher.update((content.len() as u64).to_le_bytes());
                hasher.update(content);
            }
        }
        hasher.update([0]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

fn metadata_line(name: &Path, meta: &fs::Metadata) -> String {
    format!(
        "{}\0{}\0{}\0{}\n",
        name.to_string_lossy(),
        meta.len(),
        meta.mtime_nsec() + meta.mtime() * 1_000_000_000,
        meta.mode()
    )
}

/// `root` is canonical, so a resolved symlink target can be compared with it.
fn walk(root: &Path, directory: &Path, hasher: &mut Sha256) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(directory)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<_>>()?;
    entries.sort();
    for entry in entries {
        let meta = fs::symlink_metadata(&entry)?;
        let relative = entry.strip_prefix(root).unwrap_or(&entry);
        hasher.update(metadata_line(relative, &meta).as_bytes());
        if meta.is_symlink() {
            hasher.update(fs::read_link(&entry)?.to_string_lossy().as_bytes());
            let resolved = fs::canonicalize(&entry)?;
            if !resolved.starts_with(root) {
                let target = fs::metadata(&resolved)?;
                if target.is_dir() {
                    // Its contents are not walked, so a change inside it would go unseen.
                    anyhow::bail!("{} links to a directory outside the input", entry.display());
                }
                hasher.update(metadata_line(&resolved, &target).as_bytes());
            }
            continue;
        }
        if meta.is_dir() {
            walk(root, &entry, hasher)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_input_never_hashes_like_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input");
        let missing = fingerprint(std::slice::from_ref(&input));
        fs::write(&input, "M").unwrap();
        assert_ne!(fingerprint(std::slice::from_ref(&input)), missing);
        fs::write(&input, "missing").unwrap();
        assert_ne!(fingerprint(std::slice::from_ref(&input)), missing);
    }
}
