//! Push the landed commit, prove it at the push endpoint, one merged retry.

use super::*;

impl Job<'_> {
    /// Pushes the landed commit and proves it arrived. With `readback_first` (recovery and
    /// resume) the remote is read before any push, so an accepted push is never repeated.
    pub(super) fn deliver(&mut self, readback_first: bool) -> Step<()> {
        let remote = self.ticket.remote.clone().unwrap_or_default();
        let url = self
            .git
            .run(&self.repo.common, &["remote", "get-url", "--push", &remote])?;
        let landed = self.ticket.landed.clone().unwrap_or_default();
        if readback_first {
            match self.prove(&url, &landed)? {
                Proof::Delivered => return self.set_phase(Phase::Verified),
                Proof::Unknown(message) => return Err(unconfirmed(message)),
                Proof::Absent(_) => {}
            }
        }
        self.set_phase(Phase::Pushing)?;
        let pushed = self.push(&remote, &landed)?;
        if pushed.success() {
            crash_point("push");
        }
        let remote_tip = match self.prove(&url, &landed)? {
            Proof::Delivered => return self.set_phase(Phase::Verified),
            Proof::Unknown(message) => return Err(unconfirmed(message)),
            Proof::Absent(remote_tip) => remote_tip,
        };
        let moved = match &remote_tip {
            Some(tip) => !self.git.is_ancestor(&self.repo.common, tip, &landed)?,
            None => false,
        };
        if !moved || self.ticket.push_retried {
            return Err(pending(push_message(&pushed)));
        }
        let tip = remote_tip.unwrap_or_default();
        self.log(&format!(
            "{remote}/{} moved to {}; merging it once",
            self.ticket.target,
            short(&tip)
        ));
        self.ticket.push_retried = true;
        self.merge_moved_remote(&remote, &tip)?;
        let landed = self.ticket.landed.clone().unwrap_or_default();
        let pushed = self.push(&remote, &landed)?;
        match self.prove(&url, &landed)? {
            Proof::Delivered => self.set_phase(Phase::Verified),
            Proof::Unknown(message) => Err(unconfirmed(message)),
            Proof::Absent(_) => Err(pending(push_message(&pushed))),
        }
    }

    pub(super) fn push(&self, remote: &str, commit: &str) -> Step<Finished> {
        let refspec = format!("{commit}:refs/heads/{}", self.ticket.target);
        let args = ["push", "--quiet", remote, &refspec];
        Ok(self
            .git
            .raw_network(&self.repo.main, &args, &[("WHEELSDOWN_PUSH", "1")])?)
    }

    /// Asks the push endpoint whether it has `commit` at, or behind, the target tip.
    pub(super) fn prove(&self, url: &str, commit: &str) -> Step<Proof> {
        let target_ref = format!("refs/heads/{}", self.ticket.target);
        let listed =
            self.git
                .raw_network(&self.repo.main, &["ls-remote", url, &target_ref], &[])?;
        if !listed.success() {
            return Ok(Proof::Unknown(format!(
                "cannot read back {url}: {}",
                network_message(&listed)
            )));
        }
        let text = listed.stdout_text();
        let Some(tip) = text.split_whitespace().next().map(str::to_string) else {
            return Ok(Proof::Absent(None));
        };
        if tip == commit {
            return Ok(Proof::Delivered);
        }
        let tip = match self.fetch_into_private_ref(url) {
            Ok(fetched) => fetched,
            Err(_) => {
                return Ok(Proof::Unknown(format!(
                    "cannot fetch {url} to check ancestry"
                )));
            }
        };
        if self.git.is_ancestor(&self.repo.common, commit, &tip)? {
            return Ok(Proof::Delivered);
        }
        Ok(Proof::Absent(Some(tip)))
    }

    /// The bounded push retry: merge the moved remote tip with the local landing, recheck,
    /// advance the local target from the landing to that merge.
    pub(super) fn merge_moved_remote(&mut self, remote: &str, tip: &str) -> Step<()> {
        let landed = self.ticket.landed.clone().unwrap_or_default();
        scratch::reset(&self.git, self.repo, &landed, &self.links())?;
        let message = format!("Merge {remote}/{}", self.ticket.target);
        let merged = self.merge_in_scratch(tip, &message)?.map_err(|paths| {
            pending(format!(
                "{remote}/{} moved and merging it conflicts in:\n{paths}",
                self.ticket.target
            ))
        })?;
        self.keep_candidate(&merged)?;
        self.ticket.candidate = Some(merged);
        self.ticket.expected_local = Some(landed);
        self.ticket.integration_base = Some(tip.to_string());
        self.ticket.remote_base = Some(tip.to_string());
        if let Some(drift) = self.check_once()? {
            return Err(pending(format!(
                "no stale green on the push retry: {drift}"
            )));
        }
        match self.advance()? {
            Advance::Done => {
                self.ticket.landed = self.ticket.candidate.clone();
                self.set_phase(Phase::LandedLocal)
            }
            Advance::Moved => Err(pending("the local target moved during the push retry")),
        }
    }
}
