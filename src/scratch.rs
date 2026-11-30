//! The private detached worktree where candidates are merged and checked.

use crate::git::Git;
use crate::repo::{Repo, SCRATCH};
use anyhow::{Context, Result, bail};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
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

    let owned = fs::read_to_string(&marker)
        .ok()
        .filter(|recorded| Path::new(recorded.trim()) == path);
    if owned.is_some() && registered.is_none() {
        // First use was interrupted, or the scratch was pruned by hand. The marker is written
        // before `git worktree add`, so what sits at this path is ours: rebuild it.
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_symlink()) {
            bail!("{} is a symlink; refusing to reset it", path.display());
        }
        if path.exists() {
            fs::remove_dir_all(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
        git.raw(&repo.main, &["worktree", "prune"])?;
        create(git, repo, commit)?;
    } else if owned.is_none() {
        if registered.is_some() {
            bail!(
                "{} is a registered worktree that wheelsdown did not create; \
                 remove it with `git worktree remove` if it is yours",
                path.display()
            );
        }
        if path.exists() {
            bail!(
                "{} exists but was not created by wheelsdown; move it away",
                path.display()
            );
        }
        create(git, repo, commit)?;
    } else if registered.is_some_and(|worktree| !worktree.detached) {
        bail!("scratch worktree registration changed; refusing to reset it");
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
    // Ownership is recorded first, so an interrupted creation is still recognised as ours.
    let marker = repo.state().join("scratch");
    fs::write(&marker, path_text.as_bytes())?;
    fs::set_permissions(&marker, fs::Permissions::from_mode(0o600))?;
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
///
/// The candidate decides what the scratch contains, so nothing may redirect a link outside
/// it: every ancestor of a destination inside the scratch must be a real directory, and an
/// existing destination must already be our link to the configured source.
fn link_shared(repo: &Repo, links: &[String]) -> Result<()> {
    let scratch = repo.scratch();
    for link in links {
        let source = repo.main.join(link);
        let destination = scratch.join(link);
        if let Some(parent) = Path::new(link).parent() {
            refuse_symlinked_ancestors(&scratch, parent, link)?;
        }
        match fs::symlink_metadata(&destination) {
            Ok(meta) => {
                let ours = meta.is_symlink()
                    && fs::read_link(&destination).is_ok_and(|target| target == source);
                if !ours {
                    bail!(
                        "the candidate has `{link}`, where checkout.links needs a link to {}; \
                         remove it from the branch or from checkout.links",
                        source.display()
                    );
                }
                continue;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context(format!("cannot inspect {link}")),
        }
        if !source.exists() {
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

/// Refuses when any existing ancestor of `relative` inside `root` is not a real directory.
fn refuse_symlinked_ancestors(root: &Path, relative: &Path, link: &str) -> Result<()> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => bail!(
                "the candidate makes {} a symlink or file, so checkout.links `{link}` would \
                 point outside the scratch worktree; refusing",
                current.strip_prefix(root).unwrap_or(&current).display()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).context(format!("cannot inspect {link}")),
        }
    }
    Ok(())
}
