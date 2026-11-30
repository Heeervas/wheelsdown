//! Locating the repository: its common Git directory, main worktree and wheelsdown state.

use crate::git::{Git, scrubbed_environment};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const STATE_DIR: &str = "wheelsdown";
pub const SCRATCH: &str = ".worktrees/wheelsdown";

#[derive(Clone)]
pub struct Repo {
    /// `<git-common-dir>`, shared by all worktrees.
    pub common: PathBuf,
    /// The main worktree, home of `.worktrees/wheelsdown`.
    pub main: PathBuf,
}

impl Repo {
    /// Finds the repository that contains `cwd`.
    pub fn discover(cwd: &Path) -> Result<Repo> {
        let git = local_git();
        let finished = git.raw(
            cwd,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?;
        if !finished.success() {
            bail!("not inside a Git repository: {}", cwd.display());
        }
        Self::from_common(Path::new(&finished.stdout_text()))
    }

    pub fn from_common(common: &Path) -> Result<Repo> {
        let common = common
            .canonicalize()
            .with_context(|| format!("cannot resolve {}", common.display()))?;
        let worktrees = local_git().worktrees(&common)?;
        let Some(first) = worktrees.first() else {
            bail!("Git reported no worktrees for {}", common.display());
        };
        if first.bare {
            bail!(
                "bare repositories are not supported; run wheelsdown from a repository with a main worktree"
            );
        }
        let main = first
            .path
            .canonicalize()
            .unwrap_or_else(|_| first.path.clone());
        Ok(Repo { common, main })
    }

    pub fn state(&self) -> PathBuf {
        self.common.join(STATE_DIR)
    }

    pub fn scratch(&self) -> PathBuf {
        self.main.join(SCRATCH)
    }
}

/// Git for repository-level bookkeeping in the current process's environment, without redirects.
pub fn local_git() -> Git {
    Git::new(scrubbed_environment(), Duration::from_secs(300))
}
