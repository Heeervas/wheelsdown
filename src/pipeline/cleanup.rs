//! Guarded cleanup: retire the slice's worktree, local branch and remote branch together,
//! only when that is provably safe; otherwise keep all three and say why.

use super::*;
use crate::git::Worktree;
use crate::ticket::{CleanupPlan, Resource};
use deliver::single_push_url;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

/// What exists now, re-read just before any removal.
struct Observed {
    worktree: Option<Worktree>,
    branch: Option<String>,
    remote_branch: Option<String>,
}

fn resource(status: &str, reason: impl Into<String>) -> Resource {
    Resource {
        status: status.to_string(),
        reason: reason.into(),
    }
}

/// Every present resource kept for `reason`; missing ones reported absent.
fn keep_all(observed: &Observed, reason: &str) -> CleanupReport {
    let pick = |present: bool| {
        if present {
            resource("kept", reason)
        } else {
            resource("absent", "not found")
        }
    };
    CleanupReport {
        worktree: pick(observed.worktree.is_some()),
        branch: pick(observed.branch.is_some()),
        remote_branch: pick(observed.remote_branch.is_some()),
    }
}

impl Job<'_> {
    pub(super) fn cleanup(&mut self) -> Step<()> {
        if self.ticket.keep {
            self.ticket.cleanup = Some(CleanupReport::all_kept("--keep"));
            return Ok(());
        }
        let report = match self.observe_resources()? {
            Ok(observed) => self.retire(&observed)?,
            Err(reason) => CleanupReport::all_kept(&reason),
        };
        self.ticket.cleanup = Some(report);
        self.set_phase(Phase::Cleaned)
    }

    fn branch_ref(&self) -> String {
        format!("refs/heads/{}", self.ticket.branch)
    }

    /// `Ok(Err(reason))` when a resource cannot be observed: unknown means keep.
    fn observe_resources(&self) -> Step<std::result::Result<Observed, String>> {
        let cwd = &self.repo.common;
        let branch_ref = self.branch_ref();
        let worktree = self
            .git
            .worktrees(cwd)?
            .into_iter()
            .find(|worktree| worktree.branch.as_deref() == Some(branch_ref.as_str()));
        let branch = self.git.resolve(cwd, &branch_ref)?;
        let mut remote_branch = None;
        if self.ticket.remote.is_some() {
            let url = match single_push_url(
                &self.git,
                cwd,
                self.ticket.remote.as_deref().unwrap_or_default(),
            )? {
                Ok(url) => url,
                Err((message, _)) => return Ok(Err(message)),
            };
            // A delayed cleanup may meet a remapped remote: delivery must hold at the endpoint
            // the remote branch is deleted from.
            let landed = self.ticket.landed.clone().unwrap_or_default();
            match self.prove(&url, &landed)? {
                Proof::Delivered => {}
                Proof::Absent(_) => {
                    return Ok(Err(format!(
                        "{} does not have the landed commit",
                        crate::redact::urls(&url)
                    )));
                }
                Proof::Unknown(message) => return Ok(Err(message)),
            }
            let listed =
                self.git
                    .raw_network(&self.repo.main, &["ls-remote", &url, &branch_ref], &[])?;
            if !listed.success() {
                return Ok(Err(format!(
                    "cannot read the remote branch: {}",
                    network_message(&listed)
                )));
            }
            let text = listed.stdout_text();
            remote_branch = text.split_whitespace().next().map(str::to_string);
        }
        Ok(Ok(Observed {
            worktree,
            branch,
            remote_branch,
        }))
    }

    fn retire(&mut self, observed: &Observed) -> Step<CleanupReport> {
        if let Some(reason) = self.blocker(observed)? {
            return Ok(keep_all(observed, &reason));
        }
        // Journal exactly what will be removed before removing anything; a retry after a
        // crash enforces this first plan instead of writing a new one.
        if self.ticket.cleanup_plan.is_none() {
            self.ticket.cleanup_plan = Some(CleanupPlan {
                worktree: observed
                    .worktree
                    .as_ref()
                    .map(|worktree| worktree.path.to_string_lossy().to_string()),
                worktree_head: observed
                    .worktree
                    .as_ref()
                    .and_then(|worktree| worktree.head.clone()),
                worktree_gitdir: observed
                    .worktree
                    .as_ref()
                    .and_then(|worktree| backlinked_gitdir(&worktree.path)),
                branch: observed.branch.clone(),
                remote_branch: observed.remote_branch.clone(),
            });
            self.save()?;
        }

        let mut report = keep_all(observed, "");
        let cwd = self.repo.common.clone();
        if let Some(worktree) = &observed.worktree {
            let path = worktree.path.to_string_lossy().to_string();
            let removed = self.git.raw(&cwd, &["worktree", "remove", &path])?;
            if !removed.success() {
                let reason = format!("git worktree remove refused: {}", removed.stderr_text());
                return Ok(keep_all(observed, &reason));
            }
            let mut reason = path;
            if !self.uninspectable.is_empty() {
                let pids: Vec<String> = self.uninspectable.iter().map(u32::to_string).collect();
                reason.push_str(&format!(
                    " ({} same-user processes could not be inspected: pid {})",
                    pids.len(),
                    pids.join(", ")
                ));
            }
            report.worktree = resource("removed", reason);
            crash_point("worktree-remove");
        }
        let branch_ref = self.branch_ref();
        let checked_out = self
            .git
            .worktrees(&cwd)?
            .into_iter()
            .find(|worktree| worktree.branch.as_deref() == Some(branch_ref.as_str()));
        if let Some(worktree) = checked_out {
            let reason = format!(
                "`{}` is checked out in {}",
                self.ticket.branch,
                worktree.path.display()
            );
            if observed.branch.is_some() {
                report.branch = resource("kept", &reason);
            }
            if observed.remote_branch.is_some() {
                report.remote_branch = resource("kept", &reason);
            }
            return Ok(report);
        }
        if let Some(oid) = &observed.branch {
            let deleted = self
                .git
                .raw(&cwd, &["update-ref", "-d", &self.branch_ref(), oid])?;
            report.branch = if deleted.success() {
                resource("removed", short(oid))
            } else {
                resource("kept", deleted.stderr_text())
            };
        }
        if let Some(oid) = &observed.remote_branch {
            report.remote_branch = self.delete_remote_branch(oid)?;
        }
        Ok(report)
    }

    /// The only forced operation: a lease on the exact observed tip.
    fn delete_remote_branch(&self, oid: &str) -> Step<Resource> {
        let remote = self.ticket.remote.clone().unwrap_or_default();
        let branch_ref = self.branch_ref();
        let lease = format!("--force-with-lease={branch_ref}:{oid}");
        let delete = format!(":{branch_ref}");
        let args = ["push", "--quiet", &lease, &remote, &delete];
        let pushed = self
            .git
            .raw_network(&self.repo.main, &args, &[("WHEELSDOWN_PUSH", "1")])?;
        if pushed.success() {
            return Ok(resource("removed", short(oid)));
        }
        Ok(resource("kept", network_message(&pushed)))
    }

    /// On a retry, what exists now must be what the first attempt journaled (or already
    /// removed): anything new, moved or replaced since then is kept.
    fn plan_mismatch(&self, observed: &Observed) -> Option<String> {
        let plan = self.ticket.cleanup_plan.as_ref()?;
        let branch = &self.ticket.branch;
        if let Some(worktree) = &observed.worktree {
            let path = worktree.path.to_string_lossy().to_string();
            let same = plan.worktree.as_deref() == Some(path.as_str())
                && plan.worktree_head == worktree.head
                && plan.worktree_gitdir.is_some()
                && plan.worktree_gitdir == backlinked_gitdir(&worktree.path);
            if !same {
                return Some(format!(
                    "the worktree for `{branch}` at {path} is not the one cleanup journaled"
                ));
            }
        }
        if observed.branch.is_some() && observed.branch != plan.branch {
            return Some(format!(
                "local branch `{branch}` changed since cleanup started"
            ));
        }
        if observed.remote_branch.is_some() && observed.remote_branch != plan.remote_branch {
            return Some(format!(
                "remote branch `{branch}` changed since cleanup started"
            ));
        }
        None
    }

    /// The first reason the three resources must be kept, if any.
    fn blocker(&mut self, observed: &Observed) -> Step<Option<String>> {
        if let Some(reason) = self.plan_mismatch(observed) {
            return Ok(Some(reason));
        }
        let landed = self.ticket.landed.clone().unwrap_or_default();
        if let Some(reason) = self.target_lost_landing(&landed)? {
            return Ok(Some(reason));
        }
        let branch = &self.ticket.branch;
        if let Some(oid) = &observed.branch
            && !self.delivered(oid, &landed)?
        {
            return Ok(Some(format!(
                "local branch `{branch}` has commits that were not delivered"
            )));
        }
        if let Some(oid) = &observed.remote_branch
            && !self.delivered(oid, &landed)?
        {
            return Ok(Some(format!(
                "remote branch `{branch}` has commits that were not delivered"
            )));
        }
        if let Some(worktree) = &observed.worktree {
            return self.worktree_blocker(worktree, observed.branch.as_deref());
        }
        Ok(None)
    }

    /// A delayed cleanup may meet a local target rolled back since the landing; the recorded
    /// landing alone would then let cleanup remove the only copy of the slice's work.
    fn target_lost_landing(&self, landed: &str) -> Step<Option<String>> {
        let target = &self.ticket.target;
        let target_ref = format!("refs/heads/{target}");
        let Some(tip) = self.git.resolve(&self.repo.common, &target_ref)? else {
            return Ok(Some(format!("the target `{target}` no longer exists")));
        };
        if self.delivered(landed, &tip)? {
            return Ok(None);
        }
        Ok(Some(format!(
            "the target `{target}` no longer contains the landed commit"
        )))
    }

    /// Whether `oid` is a known commit contained in the delivered commit.
    fn delivered(&self, oid: &str, landed: &str) -> Step<bool> {
        let cwd = &self.repo.common;
        let spec = format!("{oid}^{{commit}}");
        if !self.git.raw(cwd, &["cat-file", "-e", &spec])?.success() {
            return Ok(false);
        }
        Ok(self.git.is_ancestor(cwd, oid, landed)?)
    }

    fn worktree_blocker(
        &mut self,
        worktree: &Worktree,
        branch: Option<&str>,
    ) -> Step<Option<String>> {
        let path = &worktree.path;
        let shown = path.display();
        if *path == self.repo.main {
            return Ok(Some(format!("{shown} is the main worktree")));
        }
        if *path == self.repo.scratch() {
            return Ok(Some(format!("{shown} is the scratch worktree")));
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            return Ok(Some(format!("cannot inspect {shown}")));
        };
        let resolved = fs::canonicalize(path).ok();
        if meta.file_type().is_symlink() || resolved.as_ref() != Some(path) {
            return Ok(Some(format!("{shown} is or goes through a symlink")));
        }
        if worktree.head.as_deref() != branch {
            return Ok(Some(format!("{shown} HEAD differs from the branch")));
        }
        if backlinked_gitdir(path).is_none() {
            return Ok(Some(format!(
                "{shown} and its registration in the repository do not point at each other"
            )));
        }
        if let Some(reason) = self.dirty(path)? {
            return Ok(Some(reason));
        }
        if let Some(reason) = self.hidden_index_entries(path)? {
            return Ok(Some(reason));
        }
        let scan = scan_processes(path);
        if let Some(reason) = scan.blocker {
            return Ok(Some(reason));
        }
        self.uninspectable = scan.uninspectable;
        Ok(None)
    }

    /// Tracked changes, untracked files or ignored content other than `cleanup.allow_ignored`
    /// and the `checkout.links` symlinks.
    fn dirty(&self, path: &Path) -> Step<Option<String>> {
        let args = [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
        ];
        let status = self.git.raw(path, &args)?;
        if !status.success() {
            return Ok(Some(format!(
                "cannot read status: {}",
                status.stderr_text()
            )));
        }
        let text = String::from_utf8_lossy(&status.stdout).to_string();
        let mut fields = text.split('\0');
        while let Some(entry) = fields.next() {
            if entry.len() < 4 {
                continue;
            }
            let (code, file) = (&entry[..2], &entry[3..]);
            if code.starts_with('R') || code.starts_with('C') {
                fields.next();
            }
            if code == "!!" && self.ignored_is_allowed(path, file) {
                continue;
            }
            let kind = match code {
                "!!" => "ignored file",
                "??" => "untracked file",
                _ => "uncommitted change",
            };
            return Ok(Some(format!("{} has an {kind}: {file}", path.display())));
        }
        Ok(None)
    }

    /// `git status` (and a non-forced `git worktree remove`) does not see edits to files
    /// marked assume-unchanged or skip-worktree, so their bytes cannot be verified: keep.
    fn hidden_index_entries(&self, path: &Path) -> Step<Option<String>> {
        let listed = self.git.raw(path, &["ls-files", "-v", "-z"])?;
        if !listed.success() {
            return Ok(Some(format!(
                "cannot read the index: {}",
                listed.stderr_text()
            )));
        }
        let text = String::from_utf8_lossy(&listed.stdout).to_string();
        for entry in text.split('\0') {
            let Some(tag) = entry.chars().next() else {
                continue;
            };
            let file = entry.get(2..).unwrap_or_default();
            if tag.is_ascii_lowercase() {
                return Ok(Some(format!(
                    "{} has an assume-unchanged file whose edits Git hides: {file}",
                    path.display()
                )));
            }
            if tag == 'S' {
                return Ok(Some(format!(
                    "{} has a skip-worktree file whose edits Git hides: {file}",
                    path.display()
                )));
            }
        }
        Ok(None)
    }

    fn ignored_is_allowed(&self, root: &Path, file: &str) -> bool {
        let file = file.trim_end_matches('/');
        let config = self.config();
        let allowed = config.cleanup.allow_ignored.iter().any(|entry| {
            let entry = entry.trim_end_matches('/');
            file == entry || file.starts_with(&format!("{entry}/"))
        });
        let link = config.checkout.links.iter().any(|link| {
            link.trim_end_matches('/') == file
                && fs::symlink_metadata(root.join(file)).is_ok_and(|meta| meta.is_symlink())
        });
        allowed || link
    }
}

/// The worktree's administrative directory, if its `.git` file points there and that
/// directory's `gitdir` points back at this worktree.
fn backlinked_gitdir(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path.join(".git")).ok()?;
    let gitdir = path.join(text.trim().strip_prefix("gitdir: ")?);
    let gitdir = fs::canonicalize(gitdir).ok()?;
    let back = fs::read_to_string(gitdir.join("gitdir")).ok()?;
    let back = gitdir.join(back.trim());
    let points_back = fs::canonicalize(back).ok()? == fs::canonicalize(path.join(".git")).ok()?;
    points_back.then(|| gitdir.to_string_lossy().to_string())
}

struct Scan {
    /// Why the worktree must be kept, if a process uses it or the scan failed.
    blocker: Option<String>,
    /// Same-user processes the kernel refused to show (reported with the removal).
    uninspectable: Vec<u32>,
}

/// Looks for a same-user process with its working directory or an open file inside `root`.
///
/// Zombies (no cwd) are ignored. Processes the kernel refuses to show (permission denied:
/// non-dumpable processes such as the systemd user manager, ssh-agent or setcap daemons) are
/// skipped but listed, as in the lander this was extracted from; any other failure to read a
/// process counts as unknown and keeps the worktree. wheelsdown's own observers (`land` or
/// `wait` run from inside the worktree) are not activity.
fn scan_processes(root: &Path) -> Scan {
    let mut scan = Scan {
        blocker: None,
        uninspectable: Vec::new(),
    };
    scan.blocker = find_process(root, &mut scan.uninspectable);
    scan
}

fn find_process(root: &Path, uninspectable: &mut Vec<u32>) -> Option<String> {
    let me = std::process::id();
    let uid = rustix::process::getuid().as_raw();
    let own_binary = std::env::current_exe().ok();
    let Ok(entries) = fs::read_dir("/proc") else {
        return Some("cannot list processes in /proc".to_string());
    };
    let inside = |link: &Path| {
        let text = link.to_string_lossy();
        let path = PathBuf::from(text.trim_end_matches(" (deleted)"));
        path.starts_with(root)
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let owned = fs::metadata(entry.path()).is_ok_and(|meta| meta.uid() == uid);
        if pid == me || !owned {
            continue;
        }
        let process = entry.path();
        if own_binary.is_some() && fs::read_link(process.join("exe")).ok() == own_binary {
            continue;
        }
        match fs::read_link(process.join("cwd")) {
            Ok(cwd) if inside(&cwd) => {
                return Some(format!("process {pid} has its working directory there"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                uninspectable.push(pid);
                continue;
            }
            Err(_) => return Some(format!("cannot inspect process {pid}")),
        }
        let descriptors = match fs::read_dir(process.join("fd")) {
            Ok(descriptors) => descriptors,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                uninspectable.push(pid);
                continue;
            }
            Err(_) => return Some(format!("cannot inspect process {pid}")),
        };
        for descriptor in descriptors.flatten() {
            if fs::read_link(descriptor.path()).is_ok_and(|link| inside(&link)) {
                return Some(format!("process {pid} has a file open there"));
            }
        }
    }
    None
}
