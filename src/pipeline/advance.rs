//! Moving the local target to the candidate, by compare-and-swap or `--ff-only`.

use super::*;

impl Job<'_> {
    /// Moves the local target from the expected base to the candidate, never anywhere else.
    pub(super) fn advance(&mut self) -> Step<Advance> {
        self.set_phase(Phase::Advancing)?;
        let candidate = self.ticket.candidate.clone().unwrap_or_default();
        let expected = self.ticket.expected_local.clone().unwrap_or_default();
        let target_ref = format!("refs/heads/{}", self.ticket.target);
        let cwd = self.repo.common.clone();
        let current = self.current_target()?;
        if self.git.is_ancestor(&cwd, &candidate, &current)? {
            return Ok(Advance::Done);
        }
        if current != expected {
            return Ok(Advance::Moved);
        }
        let checked_out = self
            .git
            .worktrees(&cwd)?
            .into_iter()
            .find(|worktree| worktree.branch.as_deref() == Some(target_ref.as_str()));
        let attempt = match &checked_out {
            Some(worktree) => {
                let head = self
                    .git
                    .raw(&worktree.path, &["symbolic-ref", "--quiet", "HEAD"])?;
                if head.stdout_text() != target_ref {
                    return Err(refused(
                        format!(
                            "{} no longer has `{}` checked out",
                            worktree.path.display(),
                            self.ticket.target
                        ),
                        None,
                    ));
                }
                if self.current_target()? != expected {
                    return Ok(Advance::Moved);
                }
                let args = [
                    "merge",
                    "--quiet",
                    "--ff-only",
                    "--no-autostash",
                    "--no-squash",
                    "--no-overwrite-ignore",
                    &candidate,
                ];
                self.git.raw(&worktree.path, &args)?
            }
            None => self
                .git
                .raw(&cwd, &["update-ref", &target_ref, &candidate, &expected])?,
        };
        if attempt.success() {
            crash_point("advance");
        }
        let after = self.current_target()?;
        if !attempt.success() {
            if self.git.is_ancestor(&cwd, &candidate, &after)? {
                return Ok(Advance::Done);
            }
            if after != expected {
                return Ok(Advance::Moved);
            }
            let place = checked_out
                .map(|worktree| format!(" in {}", worktree.path.display()))
                .unwrap_or_default();
            return Err(refused(
                format!(
                    "Git refused to move `{}`{place}: {}",
                    self.ticket.target,
                    attempt.stderr_text()
                ),
                Some("move or commit the local files Git names in the target's worktree, then land again".to_string()),
            ));
        }
        if after != candidate {
            return Err(error(
                format!(
                    "`{}` is at {} after the update, not the candidate",
                    self.ticket.target,
                    short(&after)
                ),
                "inspect the target branch; something else moved it",
            ));
        }
        Ok(Advance::Done)
    }

    pub(super) fn current_target(&self) -> Step<String> {
        let target_ref = format!("refs/heads/{}", self.ticket.target);
        let current = self.git.resolve(&self.repo.common, &target_ref)?;
        current.ok_or_else(|| {
            error(
                format!("`{}` disappeared", self.ticket.target),
                "recreate it",
            )
        })
    }
}
