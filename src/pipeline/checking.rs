//! Checks on the candidate, guarded against stale green.

use super::*;

impl Job<'_> {
    /// Runs the checks; on drift, prepares a fresh candidate and checks once more.
    pub(super) fn checks_without_drift(&mut self) -> Step<()> {
        let Some(drift) = self.check_once()? else {
            return Ok(());
        };
        if self.ticket.rechecked {
            return Err(refused(format!("no stale green: {drift}"), None));
        }
        self.ticket.rechecked = true;
        self.log(&format!(
            "{drift}; rechecking on a freshly prepared candidate"
        ));
        self.integrate()?;
        // The recheck runs the checks itself, whatever receipt integrate found.
        self.ticket.checks_reused_from = None;
        self.ticket.reused_candidate = None;
        match self.check_once()? {
            None => Ok(()),
            Some(again) => Err(refused(
                format!("no stale green: {again} (also after one recheck)"),
                Some("make the checks leave the worktree and their inputs unchanged".to_string()),
            )),
        }
    }

    /// One guarded run. `Ok(Some(reason))` means the result cannot be trusted.
    pub(super) fn check_once(&mut self) -> Step<Option<String>> {
        self.set_phase(Phase::Checking)?;
        let config = self.config().clone();
        if let Some(drift) = self.scratch_drift()? {
            return Ok(Some(drift));
        }
        // The inputs the checks see; a receipt is keyed by exactly these.
        let before = self.input_fingerprint();
        let keys = before
            .as_deref()
            .and_then(|inputs| self.receipt_keys(inputs));
        self.ticket.receipt_family = keys.as_ref().map(|keys| keys.family.clone());
        self.ticket.receipt_key = keys.map(|keys| keys.exact);
        let env = checks::check_environment(&self.ticket, &config, &self.secret);
        let logs = self.store.ticket_logs(&self.ticket.id)?;
        match checks::run_all(&config, &self.repo.scratch(), &env, &logs)? {
            Verdict::Failed(failure) => {
                let mut message = format!("check `{}` failed", failure.check);
                if failure.timed_out {
                    message = format!("check `{}` timed out", failure.check);
                }
                return Err(Halt::Refused {
                    message,
                    failure: Some(Box::new(failure)),
                    fix: Some("fix the branch, commit, then land again".to_string()),
                });
            }
            Verdict::Passed { flaky } => self.ticket.flaky |= flaky,
        }
        if let Some(drift) = self.scratch_drift()? {
            return Ok(Some(drift));
        }
        if self.input_fingerprint() != before {
            return Ok(Some(
                "check inputs changed while the checks ran".to_string(),
            ));
        }
        Ok(None)
    }

    /// The scratch must be exactly the candidate, with a clean index and tracked files.
    pub(super) fn scratch_drift(&self) -> Step<Option<String>> {
        let scratch = self.repo.scratch();
        let head = self.git.run(&scratch, &["rev-parse", "HEAD"])?;
        if Some(&head) != self.ticket.candidate.as_ref() {
            return Ok(Some("the scratch worktree HEAD moved".to_string()));
        }
        let status = self.git.run(
            &scratch,
            &[
                "status",
                "--porcelain",
                "--untracked-files=no",
                "--ignore-submodules=none",
            ],
        )?;
        if !status.is_empty() {
            return Ok(Some(format!(
                "tracked files changed during the checks:\n{status}"
            )));
        }
        Ok(None)
    }
}
