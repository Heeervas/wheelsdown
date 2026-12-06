# How wheelsdown works

Details behind the [README](../README.md). The README keeps every guarantee and limit as a short line; this page holds the conditions and mechanics.

## Contents

- [Pipeline and recovery](#pipeline-and-recovery)
- [Held landings (`--hold`)](#held-landings---hold)
- [Checks and their environment](#checks-and-their-environment)
- [Receipts: keying and reuse](#receipts-keying-and-reuse)
- [Target move and push](#target-move-and-push)
- [Push retry and a changed config](#push-retry-and-a-changed-config)
- [Cleanup eligibility](#cleanup-eligibility)
- [Locking and process groups](#locking-and-process-groups)
- [Config resolution](#config-resolution)
- [State and refs](#state-and-refs)

## Pipeline and recovery

A submission becomes a ticket, journaled step by step in the state directory. The branch is resolved to a full commit id once, at admission. Newer commits on the branch stay on the branch and do not change what lands.

Landing runs in a detached worker, not in your terminal. Killing the CLI does not stop it. The next `land`, `wait`, `resume` or `cleanup` starts a worker that observes what Git contains and continues; `status` does not advance tickets, but may create or tighten the private state directory.

Recovery trusts Git, not journal labels: if the target already contains the candidate, or the remote already has it, that step counts as done. A check-only ticket (`--check`) never enters write recovery.

Git runs with terminal prompts disabled; only fetch, push and ls-remote have network timeouts. A helper that keeps their output open is abandoned after a short drain (2 s), so a stuck fetch cannot hold the queue.

Running the same `land` again (same branch, commit, target, remote, mode, `--keep`, note, `--bootstrap` and `--hold` timeout) attaches to the pending ticket instead of queueing a duplicate.

## Held landings (`--hold`)

`wheelsdown land <branch> --hold` (optional `--hold-timeout <1..=600>`, default 180 s) reserves the head of the queue after checks pass so a short confirmation window (such as stopping a live service and taking a backup) cannot be overtaken by another landing or check.

- **Two-phase admission safety:** hold tickets are written with ticket schema version 2 (ordinary tickets stay version 1) so older wheelsdown binaries fail closed instead of advancing an unconfirmed hold. Once a store contains a v2 ticket, older binaries cannot read that store.
- **Reusable receipt required:** a flaky pass or unobservable inputs produce no reusable receipt; `--hold` refuses before holding rather than letting `confirm` fail later.
- **Reservation priority:** while holding, and after `confirm` until the local advance finishes, the ticket stays ahead of ordinary queued tickets and older `resume`/`cleanup` tickets.
- **Single atomic decision:** `confirm`, `cancel` and timeout expiry are decided once under `queue.lock`. A `confirm` accepted before the deadline stays accepted; `cancel` and expiry release private refs and the sidecar (even if the sidecar is already missing), never touch user branches, and keep the passing receipt.
- **Receipt-gated confirm:** `confirm <id>` re-runs `integrate()` and validates the exact or carried (`[receipts] irrelevant_paths`) receipt before moving the target. On a receipt miss it refuses without starting a fresh check run so a stopped service is not left down for minutes. If the remote target moves after the local advance and before the push finishes, `confirm` (and automatic crash recovery) stops with exit `4` (`push_pending`) instead of running push-retry checks; an explicit `wheelsdown resume <id>` then merges the remote tip and runs fresh checks.
- **Parking relinquishes priority:** if a confirmed hold parks in `needs_resume`, it gives up its reservation so resuming it later cannot overtake a newer active hold.
- **No automatic confirmation:** a holding result exits `3` with `outcome: "holding"`, `again: null`, and explicit `confirm` and `cancel` commands. Waiting submissions print a notice on stderr and include `blocked_by` in JSON.
- **Bounded worker wait:** the detached worker holds `run.lock` while waiting for confirmation or expiry (sleeping outside `queue.lock`) so an abandoned hold expires and cleans up on its own. If the worker is killed, the next `confirm`, `cancel`, `wait` or `land` recovers from the ticket file.

## Checks and their environment

Checks come from `wheelsdown.toml` on the target's base commit, not from the candidate. Without one, the land is refused unless you pass `--bootstrap`, which trusts the candidate's own file once (for the first config commit).

Each check runs with `sh -c` in the private scratch worktree `.worktrees/wheelsdown` (added to `.git/info/exclude`). Branch worktrees are not touched until cleanup; the worktree with the target checked out is fast-forwarded.

Environment passed to checks:

- `WHEELSDOWN_BASE`: the local target tip when the ticket was first integrated. Diff against it to see everything that enters your local target.
- `WHEELSDOWN_INTEGRATION_BASE`: the target commit the candidate was built on (the remote tip when the remote was ahead).
- `WHEELSDOWN_TIP`: your pinned commit.
- `WHEELSDOWN_CANDIDATE` and `WHEELSDOWN_TARGET`.
- `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR`, `XDG_*`, and the names in `env.pass`.

Nothing else leaks in.

No stale green: before and after the checks, the scratch worktree must be exactly the candidate, with no tracked-file or index changes and unchanged inputs. Untracked and ignored files the checks write are not inspected. Any drift triggers one fresh recheck, then a refusal.

A failure result includes the failing check, its exit code, the last 40 lines of output, the log path and a repro starting point on the kept candidate. The repro does not recreate `checkout.links` or `env.pass`; add those by hand if the check needs them.

## Receipts: keying and reuse

A passing check result is stored as a receipt. A later `land` of the same branch, commit and note, on an unchanged target and remote with unchanged inputs, can restore the exact commit that was checked instead of rerunning the checks.

- A receipt is keyed by the inputs the checks actually saw, plus `receipts.inputs` and `checkout.links`.
- Only the declared `[receipts] inputs` and the `[checkout] links` sources are fingerprinted, not everything the checks read.
- A reused result is accepted only if the restored scratch and the inputs still match.
- Inputs are compared by state, not byte for byte. A file is hashed by content. A directory is hashed as a sorted listing of each entry's relative path, size, modification time and mode; file contents inside it are not read. A symlink inside it contributes its link text, and its target's path, size, mtime and mode if the target is a file outside the directory. A link inside a directory input that points to a directory outside it, or does not resolve, disables reuse. A missing path, including a top-level dangling link, is recorded as missing.
- With `[receipts] irrelevant_paths`, a receipt of the same branch, commit, note, config, environment and inputs also holds for another integration: wheelsdown merges again and compares trees with Git pathspecs. The comparison base (`WHEELSDOWN_BASE`), the integration base and the candidate must each differ from the receipt's only inside those paths; none may touch `wheelsdown.toml` (whatever the patterns say), and a submodule change always counts, whatever the repository's `diff.ignoreSubmodules`. The scratch and inputs are then rechecked as for an exact hit. The result names the commit the checks ran on (`reused_candidate`). This is how a commit to `tasks/` during a land, or between `land --check` and `land`, keeps the passing result. You declare that no check reads those paths, and that no check depends on commit ids or history beyond file contents (they change when the target moves); wheelsdown does not verify either.
- Reuse is never guaranteed. These all mean the checks run again: a flaky pass (one that needed a retry), a missing or pruned receipt, inputs that differ from what the checks saw, inputs that cannot be observed (for example a dangling symlink).

Retention: the newest 50 receipts and the last 20 candidates, plus any a pending ticket needs.

## Target move and push

The local target moves only to the checked candidate, and only if it is still at the tip recorded when the merge started (compare-and-swap). That tip can differ from the remote base the merge used. If the target moved, wheelsdown integrates again and reruns the checks (or reuses the passing result when the move touched only `[receipts] irrelevant_paths`); the limit is 3 integration attempts in total, then the ticket is refused. A move always comes from outside the queue (the run lock serializes landings), usually a commit on the target while the land runs. `land` and `wait` print a line when it happens, the result says how many earlier candidates had passed, and the JSON carries `attempts`. The worktree that has the target checked out is updated by `git merge --ff-only`, which Git refuses if it would overwrite local files. Branch worktrees are untouched until cleanup.

The merge commit message is `Merge <branch>` or `Merge <branch>: <note>`.

Pushes name the commit explicitly and are never forced. The one forced operation is the lease-protected deletion of the landed remote branch.

After a push, wheelsdown asks the remote's push URL and checks the commit arrived. If it cannot prove that, the result is "landed locally, push pending" (exit `4`) and nothing is cleaned up. `wheelsdown resume <id>` reads the remote back first, so an accepted push is never repeated.

The remote must have exactly one push URL. Delivery is proven, and the remote branch deleted, at that one endpoint; a remote with several is refused.

## Push retry and a changed config

If the read-back after a push shows the remote target moved, wheelsdown merges that tip once and retries. It stops for review (exit `4`) if the remote's check policy differs from the one this landing was checked under. The policy is `[[checks]]`, `[env] pass`, `[checkout] links` and `[receipts]`; edits to other keys, such as timeouts or `[cleanup]`, do not stop it. Then it runs neither set of checks and the local landing stays. The retry can also end for other reasons: invalid config, a merge conflict, failed checks or unconfirmed delivery. Review the changed policy; `wheelsdown resume <id>` then merges that remote tip and runs its checks.

## Cleanup eligibility

The worktree, local branch and remote branch are judged together: all three are removed only if all are eligible, otherwise all are kept. Removal is a sequence of Git operations, not one atomic step. All of these must hold:

- The local branch named by the ticket's recorded target (not today's config) still exists and contains the landed commit, with or without a remote. Otherwise all three are kept, with the reason that the target no longer contains the landed commit (or no longer exists).
- Delivery is re-proven at the remote's push URL (only when a remote is configured).
- The local and remote branch tips are contained in what was delivered.
- No tracked changes, no untracked or ignored files (except `cleanup.allow_ignored` and `checkout.links`), and no assume-unchanged or skip-worktree entries (Git hides edits behind them).
- The path is not the main or scratch worktree, is not a symlink, and is registered with a matching back link.
- No process of yours has its working directory or an open file inside it.

The exact worktree, its HEAD and the commit ids to delete are journaled first. A later attempt keeps anything that differs from that journal. The local branch is deleted only at that id and only if no worktree has it checked out. The remote branch is deleted only under a lease on it.

The process check reads `/proc`. Processes the kernel will not show you (non-dumpable ones, such as the systemd user manager, `ssh-agent` or setcap daemons) are skipped and listed in the reason. Any other process that cannot be read keeps everything. wheelsdown's own `land` and `wait` processes do not count; a shell sitting in the worktree does.

The result lists `removed`, `kept` or `absent` per resource, with the reason.

## Locking and process groups

One run lock serializes wheelsdown. It does not serialize Git: manual `git merge`, `git push` or `git reset` on the target are not blocked.

Checks inherit the queue's lock so an orphaned check cannot race recovery. When a check ends, anything left in its process group is stopped (SIGTERM, then SIGKILL) before the queue moves on. A check that starts a process escaping its group (for example with `setsid`) blocks the queue until that process exits; `wheelsdown status` shows its PID. There is no age-based reclaim.

A check that exceeds its `timeout` has its process group sent TERM, then KILL after 10 s.

wheelsdown's own fetch, push and ls-remote do not receive the lock, so credential caches and ssh control masters are fine.

## Config resolution

`target`, `remote` and the `env.pass` names are read at submission from the `wheelsdown.toml` committed at the main worktree's `HEAD`. The worker reads the checks from the copy on the target it integrates with, and refuses the ticket, with a fix, if that copy names a different target or remote.

If that copy needs `env.pass` names the ticket did not capture, the ticket waits for `wheelsdown resume <id>`. Resume captures them from the calling shell and refuses if they are not set there.

`wheelsdown guard install` writes a pre-push hook where Git looks for hooks (`core.hooksPath` included). It guards the target configured at install time (after changing `target`, run `guard uninstall`, then `guard install`, then `guard status`), which must match `[A-Za-z0-9._/-]+` (no leading `-`, no `..`). It recognises its own hook only by the exact content it generates and never overwrites or removes any other hook. wheelsdown's own pushes set `WHEELSDOWN_PUSH=1`.

## State and refs

State lives in `<git-common-dir>/wheelsdown/`: tickets, logs, receipts. The directory is `0700` and files are `0600`. Candidates are kept at `refs/wheelsdown/candidates/<id>` and receipt commits under `refs/wheelsdown/`. Do not delete these by hand.

`env.pass` values of 4 or more bytes are replaced by `***` in results; shorter ones are not masked. wheelsdown never prints or stores URL credentials, but Git itself puts a remote URL's embedded credentials on the command line of its `git remote-http(s)` helper, even for a plain `git ls-remote origin`, whatever wheelsdown does; whether other local users can see them depends on OS process-visibility settings (for example Linux `/proc` mounted with `hidepid`): use a credential helper. `--note` text and raw check logs are kept as written. Checks, notes and logs must not contain secrets.
