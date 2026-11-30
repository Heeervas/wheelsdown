//! Integration: fetch the remote target, pick the base, merge the pinned commit.

use super::*;

impl Job<'_> {
    pub(super) fn integrate(&mut self) -> Step<()> {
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
            Some(remote) => self.fetch_target(&remote)?,
            None => None,
        };
        self.ticket.remote_base = remote_tip.clone();
        let base = self.integration_base(&local, remote_tip)?;
        self.ticket.integration_base = Some(base.clone());
        self.load_config(&base)?;
        self.ticket.checks_reused_from = None;
        self.ticket.receipt_key = self.receipt_key();
        if let Some((candidate, from)) = self.reusable_candidate(&base)? {
            scratch::reset(&self.git, self.repo, &candidate, &self.links())?;
            self.log(&format!("checks reused from {from}"));
            self.ticket.checks_reused_from = Some(from);
            self.ticket.candidate = Some(candidate.clone());
            self.keep_candidate(&candidate)?;
            self.save()?;
            return Ok(());
        }
        scratch::reset(&self.git, self.repo, &base, &self.links())?;
        let candidate = self.merge_pinned(&base)?;
        self.keep_candidate(&candidate)?;
        self.ticket.candidate = Some(candidate);
        self.save()?;
        Ok(())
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
                format!("check that `{remote}` is reachable, then land again"),
            ));
        }
        if listed.stdout_text().is_empty() {
            return Ok(None);
        }
        Ok(Some(self.fetch_into_private_ref(remote)?))
    }

    pub(super) fn fetch_ref(&self) -> String {
        format!("refs/wheelsdown/fetch/{}", self.ticket.id)
    }

    pub(super) fn fetch_into_private_ref(&self, source: &str) -> Step<String> {
        let refspec = format!("+refs/heads/{}:{}", self.ticket.target, self.fetch_ref());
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
                format!("check that `{source}` is reachable, then land again"),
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
        if config.target != self.ticket.target || config.remote != self.ticket.remote {
            return Err(error(
                "the target's wheelsdown.toml changed `target` or `remote` since this ticket was admitted",
                "submit the land again",
            ));
        }
        let missing: Vec<&String> = config
            .env
            .pass
            .iter()
            .filter(|name| !self.ticket.pass_names.contains(name))
            .collect();
        if !missing.is_empty() {
            let names: Vec<&str> = missing.iter().map(|name| name.as_str()).collect();
            return Err(Halt::Park(format!(
                "the target's checks need env.pass names not frozen at admission ({}); \
                 run `wheelsdown resume {}` from a shell that has them",
                names.join(", "),
                self.ticket.id
            )));
        }
        self.config = Some(config);
        Ok(())
    }

    pub(super) fn config(&self) -> &Config {
        self.config.as_ref().expect("config is loaded by integrate")
    }

    pub(super) fn links(&self) -> Vec<String> {
        self.config().checkout.links.clone()
    }

    /// Fast-forwards to the pinned commit when possible, else merges it in the scratch.
    pub(super) fn merge_pinned(&mut self, base: &str) -> Step<String> {
        let pinned = self.ticket.pinned.clone();
        let cwd = self.repo.common.clone();
        if self.git.is_ancestor(&cwd, &pinned, base)? {
            return Ok(base.to_string());
        }
        if self.git.is_ancestor(&cwd, base, &pinned)? {
            scratch::reset(&self.git, self.repo, &pinned, &self.links())?;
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
