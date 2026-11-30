# Changelog

## 0.1.0 (unreleased)

First release. Linux only.

- `wheelsdown land <branch>`: FIFO landing queue; the branch is pinned to a full commit id at admission.
- Merge onto the remote target tip in a private scratch worktree; run the checks from `wheelsdown.toml` as committed on the target.
- Fast-forward the local target, push it, and prove the push arrived at the remote.
- Receipts reuse a passing check result for the same candidate and inputs (`--check` then `land`).
- Guarded cleanup of the branch's worktree, local branch and remote branch, or keep all three (`--keep`).
- Journaled tickets with recovery from Git state: `wait`, `resume`, `cleanup`, `status`.
- `init`, `guard install|uninstall|status`, `skill`, and a `wt-land` entry point for Worktrunk.
- JSON output (usage errors included) and stable exit codes (0 to 4).
