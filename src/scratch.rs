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
        .is_some_and(|recorded| Path::new(recorded.trim()) == path);
    // The marker records intent, not ownership of whatever sits at the path now: the scratch
    // is recreated only where nothing exists, and nothing at this path is ever deleted.
    let present = fs::symlink_metadata(&path).is_ok();
    match (owned, registered) {
        (true, Some(worktree)) if !present => {
            // Our registration outlived its directory: clear exactly that registration.
            let shown = worktree.path.to_string_lossy();
            git.run(
                &repo.main,
                &["worktree", "remove", "--force", "--force", &shown],
            )?;
            create(git, repo, commit)?;
        }
        (true, Some(worktree)) => {
            if !worktree.detached {
                bail!("scratch worktree registration changed; refusing to reset it");
            }
        }
        (true, None) if present => bail!(
            "{} exists but is not wheelsdown's registered scratch worktree; move it away \
             (wheelsdown never deletes it), then land again",
            path.display()
        ),
        (false, Some(_)) => bail!(
            "{} is a registered worktree that wheelsdown did not create; move it with \
             `git worktree move` or remove it with `git worktree remove`, then land again",
            path.display()
        ),
        (false, None) if present => bail!(
            "{} exists but was not created by wheelsdown; move it away, then land again",
            path.display()
        ),
        (_, None) => create(git, repo, commit)?,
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

/// Re-validates (and completes) the `checkout.links` on the tree the scratch holds now, for
/// example after a merge changed it.
pub fn relink(repo: &Repo, links: &[String]) -> Result<()> {
    link_shared(repo, links)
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
