//! Receipts: a passing check result keyed by everything that could change it. The stored key
//! uses the inputs observed in the prepared scratch right before the checks ran. A later
//! ticket with the same intent looks the key up before merging, restores the exact checked
//! commit (a regenerated merge commit would never match), and re-observes the inputs after
//! restoring: they must still match the key.

use super::*;
use crate::store::Receipt;
use serde_json::json;
use sha2::{Digest, Sha256};

const RECEIPT_VERSION: u32 = 1;
/// Receipts kept, newest first, besides any a pending ticket still uses.
const KEEP_RECEIPTS: usize = 50;

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

impl Job<'_> {
    /// The digest of the check inputs now, or `None` when one cannot be observed.
    pub(super) fn input_fingerprint(&self) -> Option<String> {
        let home = self.ticket.env.get("HOME").map(String::as_str);
        let inputs = checks::input_paths(self.config(), &self.repo.main, home);
        checks::fingerprint(&inputs)
    }

    /// The receipt key for the current integration with inputs `fingerprint`, or `None` when
    /// part of the environment cannot be observed (unknown coverage means the checks run).
    pub(super) fn receipt_key(&self, fingerprint: &str) -> Option<String> {
        let config = self.config();
        let git_version = self.git.run(&self.repo.common, &["--version"]).ok()?;
        let shell = std::fs::canonicalize("/bin/sh").ok()?;
        // `env.pass` values may be secret: only their digests enter the key.
        let pass: BTreeMap<&String, Option<String>> = config
            .env
            .pass
            .iter()
            .map(|name| (name, self.secret.get(name).map(|value| digest(value))))
            .collect();
        let environment = json!({
            "env": self.ticket.env,
            "pass": pass,
            "git": git_version,
            "sh": shell,
        });
        let ticket = &self.ticket;
        let key = json!({
            "version": RECEIPT_VERSION,
            "branch": ticket.branch,
            "note": ticket.note,
            "target": ticket.target,
            "comparison_base": ticket.comparison_base,
            "integration_base": ticket.integration_base,
            "pinned": ticket.pinned,
            "remote_base": ticket.remote_base,
            "config": config,
            "environment": digest(&environment.to_string()),
            "inputs": fingerprint,
        });
        Some(digest(&key.to_string()))
    }

    fn receipt_ref(key: &str) -> String {
        format!("refs/wheelsdown/receipts/{key}")
    }

    /// The candidate a matching receipt passed on, re-validated: its ref still points at it
    /// and it contains both the integration base and the pinned commit.
    pub(super) fn reusable_candidate(
        &self,
        key: &str,
        base: &str,
    ) -> Step<Option<(String, String)>> {
        let Some(receipt) = self.store.receipt(key) else {
            return Ok(None);
        };
        let cwd = &self.repo.common;
        let kept = self.git.resolve(cwd, &Self::receipt_ref(key))?;
        if kept.as_deref() != Some(receipt.candidate.as_str()) {
            return Ok(None);
        }
        let contains_base = self.git.is_ancestor(cwd, base, &receipt.candidate)?;
        let contains_tip = self
            .git
            .is_ancestor(cwd, &self.ticket.pinned, &receipt.candidate)?;
        if !contains_base || !contains_tip {
            return Ok(None);
        }
        Ok(Some((receipt.candidate, receipt.ticket)))
    }

    /// Stores a receipt for checks that passed cleanly. A pass that needed a retry is flaky
    /// and never reusable.
    pub(super) fn record_receipt(&mut self) -> Step<()> {
        let Some(key) = self.ticket.receipt_key.clone() else {
            return Ok(());
        };
        if self.ticket.flaky {
            return Ok(());
        }
        let candidate = self.ticket.candidate.clone().unwrap_or_default();
        let name = Self::receipt_ref(&key);
        self.git
            .run(&self.repo.common, &["update-ref", &name, &candidate])?;
        self.store.write_receipt(&Receipt {
            version: RECEIPT_VERSION,
            digest: key,
            candidate,
            ticket: self.ticket.id.clone(),
            created_at: crate::now(),
        })?;
        if let Err(error) = self.prune_receipts() {
            self.log(&format!("receipt pruning skipped: {error:#}"));
        }
        Ok(())
    }

    /// Keeps the newest receipts and any a pending ticket may still reuse; removes the rest
    /// with their refs.
    fn prune_receipts(&self) -> anyhow::Result<()> {
        let mut receipts = self.store.receipts()?;
        if receipts.len() <= KEEP_RECEIPTS {
            return Ok(());
        }
        let pending: Vec<String> = self
            .store
            .list()?
            .into_iter()
            .filter(|ticket| !ticket.is_terminal())
            .filter_map(|ticket| ticket.receipt_key)
            .collect();
        receipts.sort_by_key(|receipt| std::cmp::Reverse(receipt.created_at));
        for receipt in receipts.into_iter().skip(KEEP_RECEIPTS) {
            if pending.contains(&receipt.digest) {
                continue;
            }
            let name = Self::receipt_ref(&receipt.digest);
            self.git
                .run(&self.repo.common, &["update-ref", "-d", &name])?;
            self.store.remove_receipt(&receipt.digest)?;
        }
        Ok(())
    }
}
