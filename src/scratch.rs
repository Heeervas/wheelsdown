//! The private detached worktree where candidates are merged and checked.

use crate::git::Git;
use crate::repo::{Repo, SCRATCH};
use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Write;
use std::path::Path;

const EXCLUDE_LINE: &str = "/.worktrees/wheelsdown/";

/// Creates (once) or verifies the scratch worktree, then resets it to exactly `commit`.
pub fn reset(git: &Git, repo: &Repo, commit: &str, links: &[String]) -> Result<()> {
    let path = repo.scratch();
    let marker = repo.state().join("scratch");
    let registered = git
        .worktrees(&repo.common)?
        .into_iter()
        .find(|worktree| worktree.path == path);

    let owned = fs::read_to_string(&marker).ok();
    if owned.is_some() && registered.is_none() && !path.exists() {
        // Pruned by hand: recreate it rather than wedging the queue.
        fs::remove_file(&marker)?;
        return reset(git, repo, commit, links);
    }
    match (&owned, &registered) {
        (None, Some(_)) => bail!(
            "{} is a registered worktree that wheelsdown did not create; move it away",
            path.display()
        ),
        (None, None) => create(git, repo, commit)?,
        (Some(recorded), Some(worktree)) => {
            if Path::new(recorded.trim()) != path || !worktree.detached {
                bail!("scratch worktree registration changed; refusing to reset it");
            }
        }
        (Some(_), None) => bail!(
            "{} exists but is not a registered worktree; remove it and retry",
            path.display()
        ),
    }
    if fs::symlink_metadata(&path)?.file_type().is_symlink() {
        bail!("{} is a symlink; refusing to reset it", path.display());
    }

    git.run(
        &path,
        &["checkout", "--quiet", "--detach", "--force", commit],
    )?;
    let mut clean = vec!["clean", "-ffdxq"];
    let patterns: Vec<String> = links.iter().map(|link| format!("/{link}")).collect();
    for pattern in &patterns {
        clean.push("-e");
        clean.push(pattern);
    }
    git.run(&path, &clean)?;
    link_shared(repo, links)
}

fn create(git: &Git, repo: &Repo, commit: &str) -> Result<()> {
    let path = repo.scratch();
    fs::create_dir_all(path.parent().context("scratch has no parent")?)?;
    let path_text = path.to_string_lossy();
    git.run(
        &repo.main,
        &["worktree", "add", "--quiet", "--detach", &path_text, commit],
    )?;
    git.run(
        &repo.main,
        &[
            "worktree",
            "lock",
            "--reason",
            "wheelsdown scratch",
            &path_text,
        ],
    )?;
    fs::write(repo.state().join("scratch"), path_text.as_bytes())?;
    exclude(git, repo)
}

/// Keeps the scratch out of `git status` in the main worktree when nothing ignores it yet.
fn exclude(git: &Git, repo: &Repo) -> Result<()> {
    let ignored = git
        .raw(&repo.main, &["check-ignore", "-q", &format!("{SCRATCH}/")])?
        .success();
    if ignored {
        return Ok(());
    }
    let info = repo.common.join("info");
    fs::create_dir_all(&info)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(info.join("exclude"))?;
    writeln!(file, "{EXCLUDE_LINE}")?;
    Ok(())
}

/// Symlinks each `checkout.links` path from the main worktree into the scratch.
fn link_shared(repo: &Repo, links: &[String]) -> Result<()> {
    for link in links {
        let source = repo.main.join(link);
        let destination = repo.scratch().join(link);
        if !source.exists() || fs::symlink_metadata(&destination).is_ok() {
            continue;
        }
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(&source, &destination)
            .with_context(|| format!("cannot link {link} into the scratch worktree"))?;
    }
    Ok(())
}
