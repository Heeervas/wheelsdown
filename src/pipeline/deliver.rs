//! Push the landed commit, prove it at the push endpoint, one merged retry.

use super::*;

impl Job<'_> {
    /// Pushes the landed commit and proves it arrived. With `readback_first` (recovery and
    /// resume) the remote is read before any push, so an accepted push is never repeated.
    pub(super) fn deliver(&mut self, readback_first: bool) -> Step<()> {
        let remote = self.ticket.remote.clone().unwrap_or_default();
        let url = self.push_url()?;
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
        let delivery = self.ticket.delivery_branch().to_string();
        if delivery != self.ticket.target {
            // The one merged retry integrates the moved target; a diverged push branch is
            // reconciled by hand.
            return Err(pending(format!(
                "{remote}/{delivery} moved to {}, which the landing does not contain; reconcile \
                 `{delivery}` by hand (wheelsdown never forces), then `wheelsdown resume {}`",
                short(&tip),
                self.ticket.id
            )));
        }
        if self.ticket.hold_decision == Some(HoldDecision::Confirmed) && !self.ticket.hold_resumed {
            return Err(pending(format!(
                "{remote}/{} moved to {} during confirmed hold delivery; skipping push-retry checks so a stopped service is not delayed. Restart any stopped service, then run `wheelsdown resume {}`",
                self.ticket.target,
                short(&tip),
                self.ticket.id
            )));
        }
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

    /// The remote's one push URL. A remote with several push URLs is refused: wheelsdown
    /// proves delivery, and deletes the remote branch, at exactly one endpoint.
    pub(super) fn push_url(&self) -> Step<String> {
        let remote = self.ticket.remote.clone().unwrap_or_default();
        let urls = single_push_url(&self.git, &self.repo.common, &remote)?;
        urls.map_err(|(message, fix)| error(message, fix))
    }

    /// The retry merges `tip`, so its committed wheelsdown.toml is the policy that applies.
    /// When it differs from the one this ticket ran under, nothing runs: the local landing
    /// stays, delivery stops pending, and an explicit `resume` (the review) retries onto the
    /// same tip under its config. Runs before any ticket or scratch change.
    fn adopt_retry_policy(&mut self, remote: &str, tip: &str) -> Step<()> {
        let target = self.ticket.target.clone();
        let cwd = &self.repo.common;
        let mut found = Config::at_commit(&self.git, cwd, tip);
        if matches!(found, Ok(None)) && self.ticket.bootstrap {
            found = Config::at_commit(&self.git, cwd, &self.ticket.pinned);
        }
        let retry = match found {
            Ok(Some(config))
                if !config.checks.is_empty()
                    && (self.ticket.target_override || config.target == self.ticket.target)
                    && config.remote == self.ticket.remote =>
            {
                Some(config)
            }
            _ => None,
        };
        if same_policy(retry.as_ref(), self.config.as_ref()) {
            return Ok(());
        }
        let reviewed = self.ticket.policy_review.as_deref() == Some(tip);
        let Some(config) = retry else {
            return Err(pending(format!(
                "{remote}/{target} moved to {} and its wheelsdown.toml is missing, invalid or \
                 changes `target`/`remote`; nothing was run on the merge. Fix wheelsdown.toml on \
                 {remote}/{target}, then `wheelsdown resume {}`",
                short(tip),
                self.ticket.id
            )));
        };
        if !reviewed {
            self.ticket.policy_review = Some(tip.to_string());
            self.journal_new_pass_names(&config);
            return Err(pending(format!(
                "{remote}/{target} moved to {} with a changed wheelsdown.toml; neither policy was \
                 run on the merge. Review the change, then `wheelsdown resume {}` merges it and \
                 runs its checks",
                short(tip),
                self.ticket.id
            )));
        }
        if let Some(names) = self.journal_new_pass_names(&config) {
            return Err(pending(format!(
                "the reviewed wheelsdown.toml needs env.pass names this ticket lacks ({names}); \
                 run `wheelsdown resume {}` from a shell that has them",
                self.ticket.id
            )));
        }
        self.log(&format!(
            "running the reviewed wheelsdown.toml of {}",
            short(tip)
        ));
        self.config = Some(config);
        Ok(())
    }

    pub(super) fn push(&self, remote: &str, commit: &str) -> Step<Finished> {
        let refspec = format!("{commit}:refs/heads/{}", self.ticket.delivery_branch());
        let args = ["push", "--quiet", remote, &refspec];
        Ok(self
            .git
            .raw_network(&self.repo.main, &args, &[("WHEELSDOWN_PUSH", "1")])?)
    }

    /// Asks the push endpoint whether it has `commit` at, or behind, the delivery branch tip.
    pub(super) fn prove(&self, url: &str, commit: &str) -> Step<Proof> {
        let delivery = self.ticket.delivery_branch();
        let delivery_ref = format!("refs/heads/{delivery}");
        let listed =
            self.git
                .raw_network(&self.repo.main, &["ls-remote", url, &delivery_ref], &[])?;
        if !listed.success() {
            return Ok(Proof::Unknown(format!(
                "cannot read back {}: {}",
                crate::redact::urls(url),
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
        let tip = match self.fetch_into_private_ref(url, delivery) {
            Ok(fetched) => fetched,
            Err(_) => {
                return Ok(Proof::Unknown(format!(
                    "cannot fetch {} to check ancestry",
                    crate::redact::urls(url)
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
        self.adopt_retry_policy(remote, tip)?;
        self.push_url()?;
        let landed = self.ticket.landed.clone().unwrap_or_default();
        self.reset_scratch(&landed)?;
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
        // The retry checks this merge itself: what lands no longer rests on a reused result.
        self.ticket.checks_reused_from = None;
        self.ticket.reused_candidate = None;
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

/// `Ok(Err((message, fix)))` unless `remote` has exactly one push URL.
pub fn single_push_url(
    git: &Git,
    cwd: &Path,
    remote: &str,
) -> Result<std::result::Result<String, (String, String)>> {
    let listed = git.raw(cwd, &["remote", "get-url", "--push", "--all", remote])?;
    if !listed.success() {
        return Ok(Err((
            format!(
                "cannot read the push URL of `{remote}`: {}",
                listed.stderr_text()
            ),
            format!(
                "add the remote (git remote add {remote} <url>) or change `remote` in wheelsdown.toml"
            ),
        )));
    }
    let text = listed.stdout_text();
    let urls: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    match urls.as_slice() {
        [url] => Ok(Ok(url.to_string())),
        _ => Ok(Err((
            format!(
                "remote `{remote}` has {} push URLs; wheelsdown proves delivery at exactly one",
                urls.len()
            ),
            format!(
                "keep one push URL (git remote set-url --delete --push {remote} <url>), then land again"
            ),
        ))),
    }
}

/// Whether two configs decide check results alike: same checks and their environment, links,
/// inputs and irrelevant paths (timeouts for Git and cleanup settings do not change a result).
fn same_policy(left: Option<&Config>, right: Option<&Config>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            left.checks == right.checks
                && left.env == right.env
                && left.checkout == right.checkout
                && left.receipts == right.receipts
        }
        (None, None) => true,
        _ => false,
    }
}
