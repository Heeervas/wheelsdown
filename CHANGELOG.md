# Changelog

## 0.1.5 (2026-12-18)

- `wheelsdown confirm <id> --until-local` returns exit `0` as soon as the local target advances; delivery continues in the background.
- `[git] gh_user` (or `land --gh-user <user>`) switches the `gh` account (`user` or `user@hostname`) before network Git calls.
- `wheelsdown land <branch> --target <t>` lands onto an alternate local target branch for that ticket.
- A landing whose remote target is already known to match skips the redundant fetch.
- `wheelsdown land <branch> --push-branch <name>` advances the local target as usual but pushes the landed commit to `<name>` on the remote and proves delivery there; a later plain `land` pushes the target with everything. Integration still reads the remote target. A push branch that moved to a commit the landing lacks stops with exit `4` (push pending) instead of the merged retry. These tickets use ticket schema version 3 so older binaries fail closed instead of pushing the target (upgrade wheelsdown before using `--push-branch`). Results carry `push_branch` in JSON.

## 0.1.4 (2026-12-06)

- Held landings (`wheelsdown land <branch> --hold`, optional `--hold-timeout <1..=600>`, default 180 s) with `wheelsdown confirm <id>` and `wheelsdown cancel <id>`. After checks pass with a reusable receipt, the ticket holds the head of the queue (ahead of queued and older resumed tickets) until confirmed, cancelled or expired, exits `3` with `outcome: "holding"` and `again: null`, and notifies blocked callers on stderr, JSON (`blocked_by`) and `status`. Confirming revalidates the receipt and refuses without starting a fresh check run if the target or inputs drifted outside `[receipts] irrelevant_paths`; landing early, cancelling or expiring releases the slot immediately while keeping the passing receipt. Hold tickets use ticket schema version 2 so older wheelsdown binaries fail closed instead of advancing unconfirmed (upgrade wheelsdown before using `--hold`).

## 0.1.3 (2026-12-01)

- `[receipts] irrelevant_paths`: Git glob pathspecs that no check reads, such as task notes. When the target moved only there, during a land or between `land --check` and `land`, wheelsdown merges again and reuses the passing result instead of rerunning the checks. The new base and candidate must differ from the checked ones only in those paths, never in `wheelsdown.toml`. The output says so, and the JSON names the commit the checks ran on (`reused_candidate`). Opt-in; without it nothing changes. Older versions reject the key, so upgrade wheelsdown before adding it.
- Receipt input fingerprints tell a missing path from a file with the same bytes (a file containing `missing` hashed like an absent one). In projects that declare `[receipts] inputs` or `[checkout] links`, stored receipts no longer match after upgrading, so the next landing of each branch reruns its checks once.
- A drift recheck no longer reports its checks as reused.
- When the target moves outside the queue after the checks passed, `land` and `wait` say so ("checks passed, but `main` moved outside the queue; integrating and checking again (attempt 2 of 3)"), the text result notes how many earlier candidates had passed, and the JSON carries `attempts`. Before, the output only showed `integrating` and `checking` again.
- A landing that keeps its worktree or branches for a reason other than `--keep` prints a `next:` step with `wheelsdown cleanup <id>`. For an ignored file it says to delete the file first, and that `[cleanup] allow_ignored` helps later landings.
- The skill tells agents not to commit to the target while a land runs, and never to remove a kept worktree by hand.

## 0.1.2 (2026-11-30)

- When Git has no credentials for the remote in the submitter's environment (for example an isolated `HOME` with no credential helper), the fix says so and names the `HOME` it used, instead of telling you to check that the remote is reachable.

## 0.1.1 (2026-11-30)

- `cleanup` keeps the worktree, local branch and remote branch when the current local target no longer contains the landed commit (for example after a rollback), with or without a remote. Previously a delayed cleanup without a remote checked only the recorded landing.
- The `repro` command of a failed check creates its worktree in a private `mktemp -d` directory instead of a predictable `/tmp/wheelsdown-repro-<id>` path, and quotes the target name.
- `wheelsdown resume --help` describes both cases it continues: a landed but undelivered ticket and a ticket parked until resume.
- `install.sh` accepts only a one-line checksum file naming exactly the downloaded archive, hashes that archive itself, installs through an exclusive temporary file in the install directory, and `-h` works under `curl ... | sh`.
- Release pipeline: Rust toolchain pinned to 1.100.1; the build job is read-only and a separate tag-only job publishes the assets; GitHub build provenance attestations are generated for the tarballs.
- Docs correction: Git itself passes a remote URL's embedded credentials on the command line of its `git remote-http(s)` helper, so other local users can see them regardless of wheelsdown. Use a credential helper.

## 0.1.0 (2026-11-30)

First release. Linux only.

- `wheelsdown land <branch>`: FIFO landing queue; the branch is pinned to a full commit id at admission.
- Merge onto the remote target tip in a private scratch worktree; run the checks from `wheelsdown.toml` as committed on the target.
- Fast-forward the local target, push it, and prove the push arrived at the remote.
- Receipts reuse a passing check result for the same candidate and inputs (`--check` then `land`).
- Guarded cleanup of the branch's worktree, local branch and remote branch, or keep all three (`--keep`).
- Journaled tickets with recovery from Git state: `wait`, `resume`, `cleanup`, `status`.
- `init`, `guard install|uninstall|status`, `skill`, and a `wt-land` entry point for Worktrunk.
- JSON output (usage errors included) and stable exit codes (0 to 4).
- Hardening before release: receipts keyed by the inputs the checks saw; a push retry onto a changed `wheelsdown.toml` stops for review; one push URL per remote; cleanup keeps hidden index edits and enforces its journal; bounded pipe drain and no surviving check processes; `checkout.links` confined to the scratch; a data-only guard hook; credentials redacted and private state files.
