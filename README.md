<p align="center">
  <picture>
    <img src="assets/icon.svg" width="128" height="128" alt="wheelsdown icon: landing gear down above a runway where two Git branch lines converge">
  </picture>
</p>

<h1 align="center">wheelsdown</h1>

<p align="center"><strong>A local, account-free landing queue for Git.</strong><br>
Agents and people work in parallel worktrees; wheelsdown lands their branches on <code>main</code> one at a time, with the checks run on the exact result.</p>

<p align="center">MIT licensed · Rust · Linux only in v0.1</p>

```sh
wheelsdown land my-feature
```

## Why

Parallel coding agents (or parallel humans) each finish a branch, and each wants it on `main` now. Without a gate, three things go wrong:

- **Broken `main`.** Each branch passed its own checks, but nobody ran the checks on what `main` becomes after the merge.
- **Push races.** Two sessions fetch, merge and push at once; one push is rejected, or worse, a retry lands something that was never checked.
- **Worktree litter.** Finished worktrees and branches pile up, and cleaning them by hand risks deleting work that was never delivered.

wheelsdown is one command that serializes these landings on your machine. It needs no server, no forge features and no account. It was extracted from the lander of a private agent harness, which has landed work daily for weeks.

## How it works

```
 wheelsdown land <branch>
        |
        v
  queue (FIFO)        the branch is pinned to a full commit id at admission
        |
        v
  scratch merge       remote target tip + your commit, in a private worktree
        |
        v
  checks              the commands from wheelsdown.toml on the target,
        |             run on that exact candidate
        v
  fast-forward        local target moves only if checks passed and it is
        |             still where the merge started
        v
  push                explicit commit id, never forced
        |
        v
  proof               ask the remote that the commit really arrived
        |
        v
  cleanup             retire worktree + local branch + remote branch,
                      only when provably safe
```

Every step is journaled in a per-submission ticket. If the process or the machine dies, the next `land`, `wait`, `resume` or `cleanup` starts a worker that observes what Git actually contains and continues from there (`status` only reads).

## Install

### Release binary (recommended)

Linux, x86_64 or aarch64. Downloads the pinned release, verifies its SHA-256, and installs to `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/Heeervas/wheelsdown/v0.1.0/install.sh | sh
```

Prefer to read it first: download `install.sh`, inspect it, then run `sh install.sh`. Options:

- `WHEELSDOWN_VERSION=0.1.0` selects a release; `WHEELSDOWN_INSTALL_DIR` changes the target directory.
- `sh install.sh --wt-land` also creates the `wt-land` link used by Worktrunk (see below).

The script refuses to install on a checksum mismatch or an unsupported platform. Each release has `wheelsdown-<target>.tar.gz` and a matching `.sha256` file on the [releases page](https://github.com/Heeervas/wheelsdown/releases).

### From source

```sh
cargo install --locked --git https://github.com/Heeervas/wheelsdown --tag v0.1.0
```

### Recommended companion: Worktrunk, pinned to v0.83.0

[Worktrunk](https://github.com/max-sixty/worktrunk) (`wt`) creates, switches and lists worktrees. wheelsdown does not need it, but it is the recommended way to manage the worktrees that wheelsdown lands. Install it with either:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/max-sixty/worktrunk/releases/download/v0.83.0/worktrunk-installer.sh | sh
```

```sh
cargo install --locked --version '=0.83.0' worktrunk
```

It is pinned because Worktrunk is pre-1.0 and its release notes document breaking CLI and config changes, and because its custom-subcommand support, which `wt land` uses, is marked experimental. v0.83.0 is the version wheelsdown's integration was written against. wheelsdown does not install it for you.

With the `wt-land` link next to the binary (`install.sh --wt-land`, or `ln -s wheelsdown ~/.local/bin/wt-land`), `wt land` runs `wheelsdown land`. A binary invoked as `wt-land` behaves exactly like `wheelsdown land`.

## Quickstart

In the repository you want to protect:

```sh
wheelsdown init            # writes a commented wheelsdown.toml (suggests npm / cargo / make)
$EDITOR wheelsdown.toml    # set the real check command(s)
git add wheelsdown.toml
git commit -m "Add wheelsdown config"
```

Checks are read from `wheelsdown.toml` as committed on the target branch, so this commit must be on `main` before you land. Then work in a worktree and land it from the main one. With [Worktrunk](#recommended-companion-worktrunk-pinned-to-v0830) and its shell integration (`wt config shell install`):

```sh
wt switch --create feature       # new branch and worktree, and cd into it
# ... work, commit ...
wt switch ^                      # back to the main worktree
wt land feature                  # same as `wheelsdown land feature`
```

With plain Git:

```sh
git worktree add ../feature -b feature
cd ../feature
# ... work, commit ...
cd -                             # back to the main worktree
wheelsdown land feature
```

On success the target contains your work, the remote has it, and the worktree and branches are removed. Land from outside the worktree: a shell still inside it (for example `wheelsdown land` with no branch, run from the worktree) counts as use, so the landing completes but the worktree and branch are kept; run `wheelsdown cleanup <id>` once you have left. To keep working in it on purpose, pass `--keep`. To see the evidence without landing anything:

```sh
wheelsdown land feature --check
```

A later `land` of the same branch, commit and note, on an unchanged target and remote with unchanged inputs, can reuse that passing result: it restores the exact commit that was checked instead of running the checks again. Reuse is conditional, never guaranteed: a flaky pass, a missing or pruned receipt, inputs that differ from what the checks saw, or inputs that cannot be observed (for example a dangling symlink) all mean the checks run again.

The very first config commit can be landed with `wheelsdown land <branch> --bootstrap`, which explicitly trusts the candidate's own `wheelsdown.toml` that one time.

## Using it from an agent harness

Any agent that can run shell commands can use wheelsdown. Two things are needed.

1. **The skill.** `wheelsdown skill` prints a harness-neutral Agent Skill (also in [`skills/wheelsdown/SKILL.md`](skills/wheelsdown/SKILL.md)). Save it where your harness reads skills, for example:

   ```sh
   mkdir -p ~/.claude/skills/wheelsdown && wheelsdown skill > ~/.claude/skills/wheelsdown/SKILL.md
   ```

   Other harnesses load a `SKILL.md` from their own skills directory, or accept the text in their project instructions file.
2. **Machine-readable results.** `--json` prints one JSON object on stdout (progress goes to stderr) and the [exit code](#exit-codes) tells an agent what to do next. Usage errors under `--json` are a JSON object too (`error`, `fix`, exit `2`).

Agent-specific behaviour:

- **A shell timeout does not stop the land.** The submitting command prints the ticket id and `wheelsdown wait <id>` to stderr before it waits. If the harness kills the call, run that command; it attaches to the same ticket. `--wait-timeout SECS` and `--no-wait` detach on purpose and exit with `3`.
- **`--keep` while the owner still works.** Without it, a successful land retires the branch's worktree. Pass `--keep` when the agent will keep using that worktree, and run `wheelsdown cleanup <id>` later.
- **`--check` before review.** It produces evidence on the exact candidate without touching the target.
- **Optional guard.** `wheelsdown guard install` adds a pre-push hook that refuses direct pushes to the target unless `WHEELSDOWN_PUSH=1`, so a stray `git push origin main` is caught. It goes where Git looks for hooks (`core.hooksPath` included), guards the target configured when you install it (reinstall after changing `target`; the target must be a plain branch name of letters, digits, `.`, `_`, `/` and `-`), and never overwrites or removes a hook it did not write: it recognises its own hook only by the exact content it generates.

## Command reference

| Command | What it does |
|---|---|
| `wheelsdown land [<branch>]` | Queue the branch and land it. Without a branch, uses the current branch. |
| `wheelsdown wait <id>` | Attach to a ticket and print its result. |
| `wheelsdown resume <id>` | Continue a ticket that landed locally but is not delivered (exit `4`) or that waits for resume. It reads the remote back before pushing, so an accepted push is never repeated. |
| `wheelsdown cleanup <id>` | Resume cleanup from a recorded, verified landing. Never takes a bare branch name. |
| `wheelsdown status` | Queue, lock holder and recent results. |
| `wheelsdown init` | Write a commented `wheelsdown.toml` template. |
| `wheelsdown guard install\|uninstall\|status` | Manage the opt-in pre-push hook. |
| `wheelsdown skill` | Print the embedded agent skill. |

`land` options:

| Option | Meaning |
|---|---|
| `--check` | Run the checks on the candidate and report; do not move the target. |
| `--keep` | Land, but keep the worktree, local branch and remote branch. |
| `--note <text>` | Free text stored on the ticket and used in the merge commit message (`Merge <branch>: <note>`). |
| `--expect-tip <sha>` | Refuse admission unless the branch currently points at this commit. |
| `--bootstrap` | Use the candidate's `wheelsdown.toml` when the target has none. |
| `--wait-timeout <secs>` | Stop observing after this long (exit `3`); the land continues. |
| `--no-wait` | Admit and print the ticket id, then return (exit `3`). |
| `--json` | One JSON object on stdout; progress on stderr. |

`wait`, `resume` and `cleanup` take `--json`, `--wait-timeout <secs>` and `--no-wait` like `land`. `status` takes `--json` and `--limit <N>`. Running the same `land` again (same branch, commit, target, remote, mode, `--keep`, note and `--bootstrap`) attaches to the pending ticket instead of queueing a duplicate.

`target`, `remote` and the `env.pass` names are read at submission from the `wheelsdown.toml` committed at the main worktree's `HEAD`. The worker reads the checks from the copy on the target it integrates with, and refuses the ticket (with a fix) if that copy names a different target or remote. If that copy needs `env.pass` names the ticket did not capture, the ticket waits for `wheelsdown resume <id>`, which captures them from the calling shell (and refuses if they are not set there). The remote must have exactly one push URL: wheelsdown proves delivery, and deletes the remote branch, at that one endpoint, and refuses a remote with several.

## `wheelsdown.toml`

Committed at the repository root of the target branch. Only `[[checks]]` is required.

| Key | Default | Meaning |
|---|---|---|
| `target` | `main` | Branch that receives landings. |
| `remote` | none | Remote to fetch from and push to. Without one, landings are local only. |
| `[[checks]]` `name`, `command` | required | A named shell command, run with `sh -c` in the scratch worktree. At least one check is required. |
| `[[checks]]` `timeout` | `1800` | Seconds before the check's process group is killed (TERM, then KILL after 10 s). |
| `[[checks]]` `retries` | `0` | `0` or `1`. A pass that needed the retry is reported as flaky and is never reused. |
| `[receipts] inputs` | `[]` | Extra files or directories whose content decides whether a stored check result may be reused. `~` is allowed. |
| `[checkout] links` | `[]` | Relative paths (no `..`) symlinked from your main worktree into the scratch worktree (for example `node_modules`). They count as receipt inputs. A candidate that puts a symlink or file on the way to a link, or its own file at the link path, is refused. |
| `[git] network_timeout` | `300` | Seconds before a fetch, push or ls-remote is treated as failed (it is then stopped, with a short grace before it is killed). |
| `[env] pass` | `[]` | Names of extra environment variables passed to checks. |
| `[cleanup] allow_ignored` | `[]` | Ignored paths that do not block removing a worktree. |

Checks always receive frozen commit ids and the target name: `WHEELSDOWN_BASE` (the local target tip when the ticket was first integrated; diff against it to see everything that enters your local target), `WHEELSDOWN_INTEGRATION_BASE` (the target commit the candidate was built on, the remote tip when the remote was ahead), `WHEELSDOWN_TIP` (your pinned commit), `WHEELSDOWN_CANDIDATE` and `WHEELSDOWN_TARGET`, plus `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR`, `XDG_*` and whatever `env.pass` lists. Nothing else leaks in.

### Example: Node project

```toml
target = "main"
remote = "origin"

[[checks]]
name = "typecheck"
command = "npm run typecheck"

[[checks]]
name = "test"
command = "npm test"
timeout = 900

[checkout]
links = ["node_modules"]
```

### Example: Rust project

```toml
target = "main"
remote = "origin"

[[checks]]
name = "fmt"
command = "cargo fmt --check"

[[checks]]
name = "clippy"
command = "cargo clippy --all-targets --locked -- -D warnings"

[[checks]]
name = "test"
command = "cargo test --locked"
timeout = 1200

[receipts]
inputs = ["rust-toolchain.toml"]
```

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Landed (or, with `--check`, the checks passed). |
| `1` | Refused: conflict, checks failed, or the local and remote target diverged. |
| `2` | Usage, configuration or local error. The output includes a `fix`. |
| `3` | Pending: the observer detached; the ticket keeps running. Use `wheelsdown wait <id>`. |
| `4` | Landed locally, delivery not proven (push pending or unconfirmed). Use `wheelsdown resume <id>`. |

A failure result includes the failing check, its exit code, the last 40 lines of output, the log path and a starting point for reproducing it on the kept candidate. The repro does not recreate `checkout.links` or `env.pass`; add those by hand when the check needs them. Values of `env.pass` names are replaced by `***` in the result, and URL credentials are never printed or stored, but the full check log is written as the check printed it: checks must not print secrets. The state directory is private to your user (`0700`, files `0600`). Candidates stay at `refs/wheelsdown/candidates/<id>` (the last 20 are kept).

## Safety guarantees

- **Pinned input.** The branch is resolved to a full commit id once, at admission. A branch that moves while queued does not change what lands, and the newer commits stay on the branch.
- **Checks you cannot weaken.** Checks come from `wheelsdown.toml` on the target's base commit, not from the candidate. Without one, the land is refused unless you pass `--bootstrap`.
- **No stale green.** Before and after the checks, the scratch worktree is verified to be exactly the candidate with no tracked-file or index changes, and the inputs unchanged. Untracked and ignored files the checks write are not inspected. Any drift triggers one fresh recheck, then a refusal. A stored result is keyed by the inputs the checks actually saw (an input with a link to a directory outside it is never keyed, so the checks run), and a reused one is accepted only if the restored scratch and the inputs still match. When a check ends, anything left in its process group is stopped (SIGTERM, then SIGKILL) before the queue moves on.
- **Compare-and-swap target.** The target moves only to the checked candidate and only from the base it was integrated on. If it moved, wheelsdown integrates again (at most 3 times). In a worktree that has the target checked out, the move is a `--ff-only` merge that Git itself refuses when it would overwrite local files.
- **Never your worktree.** Merging and checking happen in a private detached worktree at `.worktrees/wheelsdown` (added to `.git/info/exclude`). Your worktrees are not touched until cleanup.
- **Never forced.** Pushes name the commit explicitly and are not forced. The one forced operation is the lease-protected deletion of the landed remote branch.
- **Proof of delivery.** After a push, wheelsdown asks the remote's push URL and checks the commit arrived. If it cannot prove it, the result is "landed locally, push pending" (exit `4`) and nothing is cleaned up.
- **Same checks on the push retry.** If the remote target moved and its `wheelsdown.toml` differs from the one this landing was checked under, wheelsdown runs neither: the local landing stays and the result is exit `4`. Review the change; `wheelsdown resume <id>` then merges that remote tip and runs its checks.
- **Guarded cleanup.** The worktree, local branch and remote branch are judged together: all three are removed only if all are eligible, otherwise all are kept. Removal itself is a sequence of Git operations, not one atomic step. Removal requires: delivery re-proven at the remote's push URL; the local and remote branch tips are contained in what was delivered; no tracked changes, untracked or ignored files (except `cleanup.allow_ignored` and `checkout.links`), and no assume-unchanged or skip-worktree entries (Git hides their edits); not the main or scratch worktree, not a symlink, and registered with a matching back link; and no process of yours with its working directory or an open file inside. The exact worktree, its HEAD and the commit ids to delete are journaled first; a later attempt keeps anything that differs from that journal. The local branch is deleted only at that id and only if no worktree has it checked out, and the remote branch only under a lease on it. The process check reads `/proc`: processes the kernel will not show you (non-dumpable ones such as the systemd user manager, `ssh-agent` or setcap daemons) are skipped and listed in the reason; any other process that cannot be read keeps everything. wheelsdown's own `land` and `wait` processes do not count, but a shell sitting in the worktree does. The result lists `removed`, `kept` or `absent` per resource, with the reason.
- **Crash recovery from Git, not labels.** If the target already contains the candidate, or the remote already has it, recovery treats that step as done. A check-only ticket never enters write recovery.
- **Detached worker.** Landing runs in a worker process, not in your terminal. Killing the CLI does not stop it. Git calls inside the worker never prompt and have network timeouts, and a helper that keeps their output open is abandoned after a short drain, so a stuck fetch cannot hold the queue indefinitely.

## Known limits

- **Linux only in v0.1.** It relies on `flock` and `/proc`. Other platforms are untested and unsupported.
- **Daemons started by checks hold the queue.** Checks inherit the queue's lock so an orphaned check cannot race recovery. A check that starts a process escaping its process group (for example with `setsid`) blocks the queue until that process exits; `wheelsdown status` shows its PID. wheelsdown's own fetch, push and ls-remote do not pass the lock on, so credential caches and ssh control masters are fine.
- **The lock serializes wheelsdown, not Git.** Manual `git merge`, `git push` or `git reset` on the target by people or agents are not blocked. The compare-and-swap catches many collisions, but use `wheelsdown guard install` and discipline to keep everyone on the queue.
- **Checks run your commands with your user's permissions.** They get a restricted environment, not a sandbox. Do not land branches whose checks you do not trust, and review changes to `wheelsdown.toml` like code.
- **Hook scripts and Git config run too.** wheelsdown calls your `git`, including its hooks and credential helpers.
- **No signed reviews, no hosted service.** There is no review gate or attestation. wheelsdown proves that checks passed on a candidate, not that anyone approved it.
- **Known v0.1 edge cases.**
  - A relative push path (such as `../origin.git`) that another remote also names is not detected as the same endpoint.
  - Cleanup cannot tell whether a crash came between its removals and the same branch was then recreated at the same path, with the same HEAD, before the retry. It treats that worktree as the journaled one.
  - If a ticket waits for resume because `env.pass` gained a name, and that change is reverted, `resume` still asks for the name. Set it to any value.
  - The raw check logs keep whatever the checks print. The files are private (`0600`), but checks must not print secrets.
- **Not in v0.1:** batching with bisection, a post-submit "green" ref or train, test-impact selection, and a scratch location other than `.worktrees/wheelsdown`.

## Comparison

As of November 2026. Based on each project's public documentation read at that time, not on running them; "not established" means we did not find it documented, not that it is absent. Details are likely to change.

| Project | What it is | Where it is stronger | Where wheelsdown differs |
|---|---|---|---|
| [mergetrain](https://github.com/yongjip/mergetrain) (Python, MIT) | Local merge queue for parallel LLM agents in worktrees. | Closest relative, and ahead of v0.1: batch and ordered modes, SQLite queue, `reconcile` for interrupted pushes, opt-in validation reuse, a human push approval, path-scoped gates, multi-repo hub. | Single static binary; checks pinned to the target's committed config; ticket pinned to a commit id; reuse restores the exact checked commit; cleanup guarded by process and ignored-file checks. |
| [claude-code-merge-queue](https://github.com/funador/claude-code-merge-queue) (TypeScript, MIT) | Local merge queue for Claude Code agents. | Onboarding: `npx` init, a Claude Code worktree hook with numbered lanes, a pre-push guard. | Harness-neutral; merges and checks a scratch candidate instead of rebasing; push proof and receipts. |
| GitHub and GitLab merge queues, Mergify, bors | Forge or service merge queues. | Batching, speculative candidates, team permissions, required reviews. | Works with no forge, no account and no CI service; the checks run on your machine. |
| Ataraxy `land` | Hosted landing service. | Per-branch verdicts, culprit identification and one-command repro across many branches; remote microVM runners. | Fully local and account-free; nothing is uploaded. |
| [Worktrunk](https://github.com/max-sixty/worktrunk) `wt merge` | Worktree manager with local merge. | Worktree creation, switching and listing, hooks, a polished UX. | wheelsdown adds a queue, push and proof; the two are complementary (see `wt land`). |
| Gas Town Refinery | Merge queue inside a multi-agent workspace. | Batch merging and bisection are described in its README, and its design influenced ours (SHA pinning, proof before cleanup). We could not confirm the bisection is wired into production paths. | Standalone tool, not part of an orchestrator. |

Honest summary: if you need batching today, look at mergetrain. If you use Claude Code exclusively and want the quickest setup, look at claude-code-merge-queue. wheelsdown aims to be a small, strict, harness-neutral single binary whose landing and cleanup effects can be proved from Git.

## FAQ

**Does it need GitHub?** No. Any remote that accepts a normal `git push` works, including a bare repository on disk. With no `remote`, landings are local only.

**What if the checks pass but the push is rejected?** wheelsdown fetches and re-integrates once (unless the remote changed `wheelsdown.toml`; see the push-retry guarantee). If the push still cannot be proven, you get exit `4` and a ticket you can retry with `wheelsdown resume <id>`; nothing is cleaned up.

**My shell call timed out. Did the land stop?** No. Run the `wheelsdown wait <id>` command that was printed.

**Why did it keep my worktree?** `wheelsdown status --json` and the result list per-resource reasons. Typical causes: `--keep`, untracked or ignored files, a branch that moved after it was submitted, or a process still using the directory (often the shell you ran `land` from). Fix that and run `wheelsdown cleanup <id>`.

**Can a branch skip the checks?** No. A branch can only change the checks through a landed commit on the target, or once through `--bootstrap`.

**Where is the state?** In `<git-common-dir>/wheelsdown/` (private to your user): tickets, logs and receipts. Candidate and receipt commits are kept under `refs/wheelsdown/` (the last 20 candidates and the newest 50 receipts, plus any a pending ticket needs). Do not delete these by hand.

**Is `status` showing a stuck lock?** An orphaned process holding the run lock blocks the queue on purpose; `wheelsdown status` shows the holder's PIDs (and `--json` each ticket's `worker_pid`). There is no age-based reclaim.

## Contributing

See [AGENTS.md](AGENTS.md) for layout, gates and safety rules, and [CHANGELOG.md](CHANGELOG.md) for release notes. Use wheelsdown to land wheelsdown.

## License

[MIT](LICENSE)
