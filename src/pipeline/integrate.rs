//! Integration: fetch the remote target, pick the base, merge the pinned commit.

use super::*;

impl Job<'_> {
    pub(super) fn integrate(&mut self) -> Step<()> {
        self.integrate_with(true)
    }

    /// Integrates; with `reuse`, a matching receipt may stand in for the checks.
    pub(super) fn integrate_with(&mut self, reuse: bool) -> Step<()> {
        self.set_phase(Phase::Integrating)?;
        let target_ref = format!("refs/heads/{}", self.ticket.target);
        let Some(local) = self.git.resolve(&self.repo.common, &target_ref)? else {
            return Err(error(
                format!("target branch `{}` does not exist", self.ticket.target),
                format!(
                    "create `{}` or set `target` in wheelsdown.toml",
                    self.ticket.target
                ),
            ));
        };
        self.ticket.comparison_base.get_or_insert(local.clone());
        self.ticket.expected_local = Some(local.clone());
        let remote_tip = match self.ticket.remote.clone() {
            Some(remote) => {
                // Before any advance: delivery is provable only at a single endpoint.
                self.push_url()?;
                self.fetch_target(&remote)?
            }
            None => None,
        };
        self.ticket.remote_base = remote_tip.clone();
        let base = self.integration_base(&local, remote_tip)?;
        self.ticket.integration_base = Some(base.clone());
        self.load_config(&base)?;
        self.ticket.checks_reused_from = None;
        self.ticket.reused_candidate = None;
        self.ticket.receipt_key = None;
        self.ticket.receipt_family = None;
        if reuse && self.restore_receipt(&base)? {
            return Ok(());
        }
        self.reset_scratch(&base)?;
        let candidate = self.merge_pinned(&base)?;
        self.keep_candidate(&candidate)?;
        self.ticket.candidate = Some(candidate.clone());
        if reuse {
            self.carry_receipt(&base, &candidate)?;
        }
        self.save()?;
        Ok(())
    }

    /// Reuses a passing receipt from another integration when `[receipts] irrelevant_paths`
    /// covers every difference in both base and candidate. The scratch already holds the new
    /// candidate; as with an exact hit, the inputs must still match the receipt's.
    fn carry_receipt(&mut self, base: &str, candidate: &str) -> Step<()> {
        if self.config().receipts.irrelevant_paths.is_empty() {
            return Ok(());
        }
        let observed = self.input_fingerprint();
        let Some(keys) = observed
            .as_deref()
            .and_then(|inputs| self.receipt_keys(inputs))
        else {
            return Ok(());
        };
        let Some(carried) = self.carried_receipt(&keys.family, base, candidate)? else {
            return Ok(());
        };
        if self.scratch_drift()?.is_some() || self.input_fingerprint() != observed {
            self.log("inputs changed while checking a reusable receipt; running the checks");
            return Ok(());
        }
        self.log(&format!(
            "checks reused from {} (passed on {}; the difference is only in irrelevant paths)",
            carried.ticket,
            short(&carried.candidate)
        ));
        self.ticket.receipt_key = Some(carried.digest);
        self.ticket.checks_reused_from = Some(carried.ticket);
        self.ticket.reused_candidate = Some(carried.candidate);
        Ok(())
    }

    /// Restores the candidate of a matching receipt into the scratch. The reuse stands only if
    /// the scratch is then exactly that candidate and the inputs still match the key.
    fn restore_receipt(&mut self, base: &str) -> Step<bool> {
        let observed = self.input_fingerprint();
        let Some(key) = observed
            .as_deref()
            .and_then(|inputs| self.receipt_key(inputs))
        else {
            return Ok(false);
        };
        let Some((candidate, from)) = self.reusable_candidate(&key, base)? else {
            return Ok(false);
        };
        self.reset_scratch(&candidate)?;
        self.ticket.candidate = Some(candidate.clone());
        if self.scratch_drift()?.is_some() || self.input_fingerprint() != observed {
            self.log("receipt inputs changed while restoring its candidate; running the checks");
            return Ok(false);
        }
        self.log(&format!("checks reused from {from}"));
        self.ticket.receipt_key = Some(key);
        self.ticket.checks_reused_from = Some(from);
        self.keep_candidate(&candidate)?;
        self.save()?;
        Ok(true)
    }

    /// Fetches the exact target ref into a private ref, without tags or tracking-ref updates.
    pub(super) fn fetch_target(&mut self, remote: &str) -> Step<Option<String>> {
        let target_ref = format!("refs/heads/{}", self.ticket.target);
        let listed =
            self.git
                .raw_network(&self.repo.main, &["ls-remote", remote, &target_ref], &[])?;
        if !listed.success() {
            return Err(error(
                format!("cannot read `{remote}`: {}", network_message(&listed)),
                network_fix(&self.ticket, remote, &listed),
            ));
        }
        let text = listed.stdout_text();
        let Some(tip) = text.split_whitespace().next() else {
            return Ok(None);
        };
        if self.git.resolve(&self.repo.common, tip)?.as_deref() == Some(tip) {
            return Ok(Some(tip.to_string()));
        }
        let target = self.ticket.target.clone();
        Ok(Some(self.fetch_into_private_ref(remote, &target)?))
    }

    pub(super) fn fetch_ref(&self) -> String {
        format!("refs/wheelsdown/fetch/{}", self.ticket.id)
    }

    /// Fetches `branch` of `source` into the ticket's private ref.
    pub(super) fn fetch_into_private_ref(&self, source: &str, branch: &str) -> Step<String> {
        let refspec = format!("+refs/heads/{branch}:{}", self.fetch_ref());
        let args = [
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--refmap=",
            source,
            &refspec,
        ];
        let fetched = self.git.raw_network(&self.repo.main, &args, &[])?;
        if !fetched.success() {
            return Err(error(
                format!(
                    "cannot fetch from `{source}`: {}",
                    network_message(&fetched)
                ),
                network_fix(&self.ticket, source, &fetched),
            ));
        }
        let oid = self.git.resolve(&self.repo.common, &self.fetch_ref())?;
        oid.ok_or_else(|| error("fetch reported no commit", "land again"))
    }

    pub(super) fn integration_base(&self, local: &str, remote_tip: Option<String>) -> Step<String> {
        let Some(remote) = remote_tip else {
            return Ok(local.to_string());
        };
        let cwd = &self.repo.common;
        if remote == local || self.git.is_ancestor(cwd, &remote, local)? {
            return Ok(local.to_string());
        }
        if self.git.is_ancestor(cwd, local, &remote)? {
            return Ok(remote);
        }
        let target = &self.ticket.target;
        let name = self.ticket.remote.clone().unwrap_or_default();
        Err(refused(
            format!(
                "local `{target}` ({}) and `{name}/{target}` ({}) have diverged",
                short(local),
                short(&remote)
            ),
            Some(format!(
                "reconcile `{target}` with `{name}/{target}` by hand (wheelsdown never forces), then land again"
            )),
        ))
    }

    /// Config for a ticket recovered after its integration: the one committed at its
    /// integration base (or the candidate's with `--bootstrap`); defaults if none is readable.
    pub(super) fn load_recorded_config(&mut self) -> Step<()> {
        if self.config.is_some() {
            return Ok(());
        }
        let cwd = &self.repo.common;
        let mut found = None;
        if let Some(base) = self.ticket.integration_base.clone() {
            found = Config::at_commit(&self.git, cwd, &base).ok().flatten();
        }
        if found.is_none() && self.ticket.bootstrap {
            found = Config::at_commit(&self.git, cwd, &self.ticket.pinned)
                .ok()
                .flatten();
        }
        self.config = Some(found.unwrap_or_default());
        Ok(())
    }

    pub(super) fn load_config(&mut self, base: &str) -> Step<()> {
        let cwd = &self.repo.common;
        let target = self.ticket.target.clone();
        let config_error = |error: anyhow::Error| Halt::Error {
            message: format!("{error:#}"),
            fix: Some(format!(
                "fix wheelsdown.toml through a commit on `{target}`"
            )),
        };
        let mut found = Config::at_commit(&self.git, cwd, base).map_err(config_error)?;
        if found.is_none() && self.ticket.bootstrap {
            self.log("bootstrap: using the candidate's wheelsdown.toml");
            found = Config::at_commit(&self.git, cwd, &self.ticket.pinned).map_err(config_error)?;
        }
        let Some(config) = found else {
            return Err(error(
                format!("`{target}` at {} has no wheelsdown.toml", short(base)),
                format!(
                    "run `wheelsdown init`, commit wheelsdown.toml on `{target}`, then land again \
                     (or land the branch that adds it with --bootstrap)"
                ),
            ));
        };
        if config.checks.is_empty() {
            return Err(error(
                "wheelsdown.toml defines no checks",
                format!("add at least one [[checks]] entry on `{target}`"),
            ));
        }
        let target_mismatch = !self.ticket.target_override && config.target != self.ticket.target;
        if target_mismatch || config.remote != self.ticket.remote {
            return Err(error(
                "the target's wheelsdown.toml changed `target` or `remote` since this ticket was admitted",
                "submit the land again",
            ));
        }
        if let Some(names) = self.journal_new_pass_names(&config) {
            return Err(Halt::Park(format!(
                "the target's checks need env.pass names not frozen at admission ({names}); \
                 run `wheelsdown resume {}` from a shell that has them",
                self.ticket.id
            )));
        }
        self.config = Some(config);
        Ok(())
    }

    /// Records `env.pass` names `config` needs beyond those frozen for this ticket, so that
    /// `resume` captures them; returns them comma-separated, or `None` when there are none.
    pub(super) fn journal_new_pass_names(&mut self, config: &Config) -> Option<String> {
        let known = self.ticket.all_pass_names();
        let missing: Vec<String> = config
            .env
            .pass
            .iter()
            .filter(|name| !known.contains(name))
            .cloned()
            .collect();
        if missing.is_empty() {
            return None;
        }
        self.ticket.added_pass_names.extend(missing.iter().cloned());
        Some(missing.join(", "))
    }

    pub(super) fn config(&self) -> &Config {
        self.config.as_ref().expect("config is loaded by integrate")
    }

    pub(super) fn links(&self) -> Vec<String> {
        self.config().checkout.links.clone()
    }

    /// Resets the scratch worktree to exactly `commit`, with the configured links.
    pub(super) fn reset_scratch(&self, commit: &str) -> Step<()> {
        scratch::reset(&self.git, self.repo, commit, &self.links())?;
        Ok(())
    }

    /// Fast-forwards to the pinned commit when possible, else merges it in the scratch.
    pub(super) fn merge_pinned(&mut self, base: &str) -> Step<String> {
        let pinned = self.ticket.pinned.clone();
        let cwd = self.repo.common.clone();
        if self.git.is_ancestor(&cwd, &pinned, base)? {
            return Ok(base.to_string());
        }
        if self.git.is_ancestor(&cwd, base, &pinned)? {
            self.reset_scratch(&pinned)?;
            return Ok(pinned);
        }
        let message = match self.ticket.note.as_deref().map(str::trim) {
            Some(note) if !note.is_empty() => format!("Merge {}: {note}", self.ticket.branch),
            _ => format!("Merge {}", self.ticket.branch),
        };
        self.merge_in_scratch(&pinned, &message)?.map_err(|paths| {
            refused(
                format!(
                    "merging `{}` conflicts with `{}` in:\n{paths}",
                    self.ticket.branch, self.ticket.target
                ),
                Some(format!(
                    "merge `{}` into `{}`, resolve, commit, then land again",
                    self.ticket.target, self.ticket.branch
                )),
            )
        })
    }

    /// Merges `commit` into the scratch HEAD. `Ok(Err(paths))` is a conflict; any other
    /// failure (for example a missing Git identity) is an error, not a refusal.
    pub(super) fn merge_in_scratch(
        &self,
        commit: &str,
        message: &str,
    ) -> Step<std::result::Result<String, String>> {
        let scratch = self.repo.scratch();
        let args = [
            "merge",
            "--quiet",
            "--no-ff",
            "--no-edit",
            "-m",
            message,
            commit,
        ];
        let merged = self.git.raw(&scratch, &args)?;
        if merged.success() {
            // The merged tree is what the checks see: its links must still stay in the scratch.
            scratch::relink(self.repo, &self.links())?;
            return Ok(Ok(self.git.run(&scratch, &["rev-parse", "HEAD"])?));
        }
        let paths = self
            .git
            .run(&scratch, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap_or_default();
        let _ = self.git.raw(&scratch, &["merge", "--abort"]);
        if paths.is_empty() {
            return Err(error(
                format!("git merge failed: {}", merged.stderr_text()),
                "fix the Git problem named above (for example set user.name and user.email), then land again",
            ));
        }
        Ok(Err(paths))
    }

    pub(super) fn keep_candidate(&self, candidate: &str) -> Step<()> {
        let name = format!("refs/wheelsdown/candidates/{}", self.ticket.id);
        self.git
            .run(&self.repo.common, &["update-ref", &name, candidate])?;
        Ok(())
    }
}
