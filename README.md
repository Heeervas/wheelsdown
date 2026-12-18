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

**English** · [Español](README.es.md) · [中文](README.zh-CN.md)

## Why

Parallel agents (or humans) each finish a branch and want it on `main` now. Without a gate:

- **Broken `main`.** Each branch passed its own checks; nobody checked the merged result.
- **Push races.** Two sessions fetch, merge and push at once; a push is rejected, or a retry lands something never checked.
- **Worktree litter.** Finished worktrees pile up, and cleaning by hand risks deleting undelivered work.

wheelsdown serializes landings on your machine, with no server, forge feature or account. It was extracted from a private agent harness's lander, which has landed work daily for weeks.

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

Every step is journaled in a ticket. After a crash, the next `land`, `wait`, `resume` or `cleanup` observes what Git contains and continues (`status` does not advance tickets, but may create or tighten the private state directory). Details: [docs/how-it-works.md](docs/how-it-works.md).

## Install

### Release binary (recommended)

Linux, x86_64 or aarch64. Downloads the pinned release, verifies its SHA-256 (the checksum comes from the same release, so it detects a corrupted download, not a tampered release) and installs to `~/.local/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/Heeervas/wheelsdown/v0.1.4/install.sh | sh
```

To read it first, download and inspect `install.sh`, then run `sh install.sh`.

- `WHEELSDOWN_VERSION=0.1.4` selects a release; `WHEELSDOWN_INSTALL_DIR` changes the target directory.
- `--wt-land` also creates the `wt-land` link used by Worktrunk (below).
- It refuses a checksum mismatch or unsupported platform. Each [release](https://github.com/Heeervas/wheelsdown/releases) has `wheelsdown-<target>.tar.gz` and a `.sha256`. From v0.1.1 each archive also has a GitHub build provenance attestation; check a downloaded one with `gh attestation verify wheelsdown-<target>.tar.gz -R Heeervas/wheelsdown` (the installer checks only the checksum).

### From source

```sh
cargo install --locked --git https://github.com/Heeervas/wheelsdown --tag v0.1.4
```

### Recommended companion: Worktrunk, pinned to v0.83.0

[Worktrunk](https://github.com/max-sixty/worktrunk) (`wt`) creates, switches and lists worktrees. wheelsdown does not need or install it, but it is the recommended way to manage the worktrees wheelsdown lands.

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/max-sixty/worktrunk/releases/download/v0.83.0/worktrunk-installer.sh | sh
# or
cargo install --locked --version '=0.83.0' worktrunk
```

Why pinned: Worktrunk is pre-1.0 and documents breaking CLI and config changes. Its custom-subcommand support, which `wt land` uses, is experimental. v0.83.0 is what wheelsdown's integration was written against.

With a `wt-land` link next to the binary (`install.sh --wt-land`, or `ln -s wheelsdown ~/.local/bin/wt-land`), `wt land` runs `wheelsdown land`. A binary invoked as `wt-land` behaves exactly like `wheelsdown land`.

## Quickstart

In the repository you want to protect:

```sh
wheelsdown init            # writes a commented wheelsdown.toml (suggests npm / cargo / make)
$EDITOR wheelsdown.toml    # set the real check command(s)
git add wheelsdown.toml
git commit -m "Add wheelsdown config"
```

Checks are read from `wheelsdown.toml` as committed on the target branch. Commit it directly on `main`, or land that first config from a branch with `wheelsdown land <branch> --bootstrap` (trusts the candidate's own file once).

Then work in a worktree and land from the main one. With [Worktrunk](#recommended-companion-worktrunk-pinned-to-v0830) and its shell integration (`wt config shell install`):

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

On success the target has your work, the remote has it too when one is configured, and the worktree and branches are removed when cleanup finds that safe. Land from outside the worktree: a shell still inside it (for example `wheelsdown land` with no branch) counts as use, so the landing completes but the worktree and branch are kept. Run `wheelsdown cleanup <id>` once you have left, or pass `--keep` to keep working in it.

To get evidence without landing anything (runs the checks, or reuses a matching passing result):

```sh
wheelsdown land feature --check
```

A later `land` of the same branch, commit and note, on an unchanged target, remote and inputs, can reuse that passing result. Reuse is never guaranteed: a flaky pass, a missing receipt or changed or unobservable inputs rerun the checks ([details](docs/how-it-works.md#receipts-keying-and-reuse)). If agents commit notes or status files to the target while landings run, list those paths in `[receipts] irrelevant_paths`: a move only there then keeps the passing result.

To check a branch and hold the head of the queue for a short confirmation window (for example a live-service stop window, default 180 s, max 600 s):

```sh
wheelsdown land feature --hold                   # runs checks, then holds the slot (exit 3)
wheelsdown confirm <id>                          # lands immediately on a receipt hit
wheelsdown cancel <id>                           # releases the slot and keeps the receipt
```

While a hold is active, other submissions stay queued behind it and print a notice naming the holding ticket and remaining time. Confirming revalidates the receipt without starting a fresh check run (if the target or inputs changed outside `[receipts] irrelevant_paths`, `confirm` refuses before moving the target so downtime stays short). A hold that is cancelled or expires releases the slot and keeps its passing receipt.

## Using it from an agent harness

Any agent that can run shell commands can use wheelsdown.

1. **The skill.** `wheelsdown skill` prints a harness-neutral Agent Skill (also in [`skills/wheelsdown/SKILL.md`](skills/wheelsdown/SKILL.md)). Save it where your harness reads skills, or paste it into its project instructions:

   ```sh
   mkdir -p ~/.claude/skills/wheelsdown && wheelsdown skill > ~/.claude/skills/wheelsdown/SKILL.md
   ```
2. **Machine-readable results.** `--json` prints one JSON object on stdout (progress on stderr); the [exit code](#exit-codes) says what to do next. Usage errors under `--json` are JSON too (`error`, `fix`, exit `2`).

Agent behaviour:

- **A shell timeout does not stop the land.** The command prints the ticket id and `wheelsdown wait <id>` to stderr first; if the harness kills the call, run it to reattach. `--wait-timeout SECS` and `--no-wait` detach on purpose (exit `3`).
- **`--keep`** while the agent still uses the worktree; run `wheelsdown cleanup <id>` later.
- **`--check`** gives review evidence on the exact candidate without touching the target.
- **Optional guard.** `wheelsdown guard install` adds a pre-push hook refusing direct pushes to the target unless `WHEELSDOWN_PUSH=1`. It guards the target set at install time (after changing `target`: `guard uninstall`, `guard install`, then `guard status`; plain names of letters, digits, `.`, `_`, `/`, `-` only), honours `core.hooksPath`, and never overwrites or removes a hook it did not write.

## Command reference

| Command | What it does |
|---|---|
| `wheelsdown land [<branch>]` | Queue the branch and land it. Without a branch, uses the current branch. |
| `wheelsdown confirm <id>` | Confirm a holding ticket so it lands immediately (revalidates receipt; refuses on miss). |
| `wheelsdown cancel <id>` | Release a holding ticket without moving the target (keeps the passing receipt). |
| `wheelsdown wait <id>` | Attach to a ticket and print its result. |
| `wheelsdown resume <id>` | Continue a ticket that landed locally but is undelivered (exit `4`) or waits for resume. Reads the remote back first, so an accepted push is never repeated. |
| `wheelsdown cleanup <id>` | Resume cleanup from a recorded, verified landing. Never takes a bare branch name. |
| `wheelsdown status` | Queue, lock holder and recent results. |
| `wheelsdown init` | Write a commented `wheelsdown.toml` template. |
| `wheelsdown guard install\|uninstall\|status` | Manage the opt-in pre-push hook. |
| `wheelsdown skill` | Print the embedded agent skill. |

`land` options:

| Option | Meaning |
|---|---|
| `--check` | Run the checks on the candidate, or reuse a matching passing result, and report; do not move the target. |
| `--hold` | Run the checks and hold the landing slot until `confirm`, `cancel` or timeout (default 180 s). Conflicts with `--check`. |
| `--hold-timeout <secs>` | Seconds to hold the slot after checks pass (`1..=600`, default `180`). Requires `--hold`. |
| `--keep` | Land, but keep the worktree, local branch and remote branch. |
| `--note <text>` | Stored on the ticket and used in the merge commit message (`Merge <branch>: <note>`). |
| `--expect-tip <sha>` | Refuse admission unless the branch currently points at this commit. |
| `--bootstrap` | Use the candidate's `wheelsdown.toml` when the target has none. |
| `--push-branch <name>` | Advance the local target as usual, but push the landed commit to this branch on the remote (default: the target). See below. Conflicts with `--check`. |
| `--wait-timeout <secs>` | Stop observing after this long (exit `3`); the land continues. |
| `--no-wait` | Admit and print the ticket id, then return (exit `3`). |
| `--json` | One JSON object on stdout; progress on stderr. |

`wait`, `confirm`, `cancel`, `resume` and `cleanup` take `--json`, `--wait-timeout <secs>` and `--no-wait`. `status` takes `--json` and `--limit <N>` (default 10).

`--push-branch` keeps work off the remote target for a while: for example `--push-branch wip` delivers each landing to `origin/wip` while local `main` advances, and a later plain `land` pushes `main` with everything. Integration still reads the remote target, delivery is proven at the push branch, and a push branch that moved to a commit the landing lacks stops at exit `4` without the merged retry; reconcile it by hand, then `wheelsdown resume <id>`. The value must name a branch other than the one landed. These tickets use schema version 3, so older binaries refuse them instead of pushing the target.

Running the same `land` again (same branch, commit, target, push branch, remote, mode, `--keep`, note, `--bootstrap` and `--hold` timeout) attaches to the pending ticket instead of queueing a duplicate (attaching to a holding ticket does not renew its deadline). Submitting a plain `land` or `--check` for a branch and commit that is currently holding is refused with the holding ticket's `confirm` and `cancel` commands.

`target`, `remote` and `env.pass` names are read at submission from `wheelsdown.toml` at the main worktree's `HEAD`; the worker refuses the ticket if the target's copy names a different target or remote. A ticket needing uncaptured `env.pass` names waits for `wheelsdown resume <id>`, which captures them from your shell. The remote must have exactly one push URL ([details](docs/how-it-works.md#target-move-and-push)).

## `wheelsdown.toml`

Committed at the repository root of the target branch. Only `[[checks]]` is required.

| Key | Default | Meaning |
|---|---|---|
| `target` | `main` | Branch that receives landings. |
| `remote` | none | Remote to fetch from and push to. Without one, landings are local only. |
| `[[checks]]` `name`, `command` | required | A named shell command, run with `sh -c` in the scratch worktree. At least one check. |
| `[[checks]]` `timeout` | `1800` | Seconds before the check's process group is killed (TERM, then KILL after 10 s). |
| `[[checks]]` `retries` | `0` | `0` or `1`. A pass that needed the retry is flaky and never reused. |
| `[receipts] inputs` | `[]` | Extra files or directories whose state decides whether a stored result may be reused (file content; for a directory, each entry's path, size, mtime and mode). `~` is allowed. |
| `[receipts] irrelevant_paths` | `[]` | Git glob pathspecs from the repository root (for example `tasks/**`) that no check reads. When the target moved only there, a passing result is reused instead of rerunning the checks ([details](docs/how-it-works.md#receipts-keying-and-reuse)). `wheelsdown.toml` never counts. |
| `[checkout] links` | `[]` | Relative paths (no `..`) symlinked from your main worktree into the scratch worktree (for example `node_modules`); they count as receipt inputs. A candidate with its own file or symlink at or on the way to a link is refused. |
| `[git] network_timeout` | `300` | Seconds before a fetch, push or ls-remote is treated as failed. |
| `[env] pass` | `[]` | Names of extra environment variables passed to checks. |
| `[cleanup] allow_ignored` | `[]` | Ignored paths that do not block removing a worktree. |

Checks get a restricted environment: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR`, `XDG_*`, the `env.pass` names and five frozen `WHEELSDOWN_*` variables (`BASE`, `INTEGRATION_BASE`, `TIP`, `CANDIDATE`, `TARGET`; [meanings](docs/how-it-works.md#checks-and-their-environment)). Nothing else leaks in.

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
| `1` | Refused, cancelled or expired: conflict, checks failed, diverged target, hold cancelled, or hold expired. |
| `2` | Usage, configuration or local error. The output includes a `fix`. |
| `3` | Pending: observer detached, ticket parked until `resume`, or ticket holding the slot (`outcome: "holding"`). Run `again` (`wait` or `resume`), or deliberately run `confirm` / `cancel` for a hold (`again` is `null` while holding). |
| `4` | Landed locally, delivery not proven (push pending or unconfirmed). Use `wheelsdown resume <id>`. |

A failure result gives the failing check, its exit code, the last 40 lines of output, the log path and a repro on the kept candidate (`refs/wheelsdown/candidates/<id>`; the last 20 are kept). The repro does not recreate `checkout.links` or `env.pass`; add them by hand.

## Safety guarantees

Explained in [docs/how-it-works.md](docs/how-it-works.md).

- **Pinned input.** The branch is pinned to a full commit id at admission; later commits do not change what lands.
- **Check commands are pinned.** Commands come from `wheelsdown.toml` on the target's base commit, not the candidate. Without one the land is refused unless `--bootstrap`. A branch changes them only by landing a commit, or once via `--bootstrap`. A branch still controls what they run: it can redefine `npm test` or edit tests and build scripts, and so weaken what a check verifies. Pinning stops it skipping or replacing the commands, not from running its own code in them.
- **No stale green.** The scratch worktree must be exactly the candidate before and after the checks, and the inputs' state unchanged (see receipts in the doc); drift means one recheck, then refusal. The one exception is opt-in: with `[receipts] irrelevant_paths`, what lands may differ from what was checked in those paths only. Untracked and ignored files the checks write are not inspected ([details](docs/how-it-works.md#checks-and-their-environment)).
- **Compare-and-swap target.** The target moves only to the checked candidate, and only if the local target is still where it was when the merge started (which can differ from the remote base used). Otherwise wheelsdown integrates again and reruns the checks, 3 attempts in total, and says so in its output ([details](docs/how-it-works.md#target-move-and-push)).
- **Branch worktrees are untouched.** Merging and checking happen in a private worktree, `.worktrees/wheelsdown`. The worktree with the target checked out is updated by `git merge --ff-only`; branch worktrees are untouched until cleanup.
- **Never forced.** Pushes name the commit and are not forced. The one forced operation is the lease-protected deletion of the landed remote branch.
- **Proof of delivery.** After a push, wheelsdown asks the remote's push URL. Without proof the result is exit `4` and nothing is cleaned up.
- **Same checks on the push retry.** If the remote target moved to a commit the landing lacks, wheelsdown merges it once and retries. If the remote's check policy (`[[checks]]`, `env.pass`, `checkout.links`, `[receipts]`) differs, nothing runs and the result is exit `4`; review the changed policy before `wheelsdown resume <id>`, which runs the new checks. Edits to other keys, such as timeouts or `[cleanup]`, do not stop it ([details](docs/how-it-works.md#push-retry-and-a-changed-config)).
- **Guarded cleanup.** Worktree, local branch and remote branch are all removed only if all are provably safe (including that the local branch named by the ticket's recorded target still exists and contains the landed commit), otherwise all are kept. Removal is a sequence of Git steps, not atomic. The result lists `removed`, `kept` or `absent` per resource, with the reason ([eligibility](docs/how-it-works.md#cleanup-eligibility)).
- **Recovery from Git, not labels.** If the target or remote already has the candidate, that step is done. A check-only ticket never enters write recovery.
- **Detached worker.** Killing the CLI does not stop a land. Git runs with terminal prompts disabled; fetch, push and ls-remote have the network timeout.
- **Private state.** State directory `0700`, files `0600`. `env.pass` values of 4+ bytes show as `***` (shorter are not masked). wheelsdown never prints or stores URL credentials, but Git itself puts a remote URL's embedded credentials on the command line of its `git remote-http(s)` helper, whatever wheelsdown does; other local users can see them depending on OS process-visibility settings (for example Linux `/proc` with `hidepid`): use a credential helper. `--note` text and raw check logs are kept as written, so keep secrets out.

## Known limits

- **Linux only in v0.1.** It relies on `flock` and `/proc`; other platforms are unsupported.
- **Daemons started by checks hold the queue.** A check that starts a process escaping its process group (for example with `setsid`) blocks the queue until it exits; `wheelsdown status` shows its PID (`--json` also each ticket's `worker_pid`). There is no age-based reclaim. wheelsdown's own fetch, push and ls-remote do not pass the lock on, so credential caches and ssh control masters are fine.
- **The lock serializes wheelsdown, not Git.** Manual `git merge`, `git push` or `git reset` on the target are not blocked. The compare-and-swap catches many collisions; use `wheelsdown guard install` and discipline.
- **Checks run your commands, and the candidate's code, with your permissions.** Checks execute the candidate's scripts, tests and build files. The environment is restricted, not sandboxed. Land only branches whose code you would run yourself; review `wheelsdown.toml` changes like code. wheelsdown also runs your `git`, including hooks and credential helpers.
- **No signed reviews, no hosted service.** wheelsdown proves checks passed on a candidate, not that anyone approved it.
- **Known v0.1 edge cases.**
  - A relative push path (such as `../origin.git`) that another remote also names is not detected as the same endpoint.
  - If a crash falls between cleanup's removals and the same branch is recreated at the same path with the same HEAD before the retry, cleanup treats it as the journaled worktree.
  - If a ticket waits for resume because `env.pass` gained a name and that change is reverted, `resume` still asks for it. Set any value.
  - Raw check logs keep whatever checks print (private, `0600`).
- **Not in v0.1:** batching with bisection, a post-submit "green" ref or train, test-impact selection, and a scratch location other than `.worktrees/wheelsdown`.

## Comparison

As of November 2026. Based on each project's public documentation read at that time, not on running them; "not established" means we did not find it documented, not that it is absent. Details are likely to change.

| Project | What it is | Where it is stronger | Where wheelsdown differs |
|---|---|---|---|
| [mergetrain](https://github.com/yongjip/mergetrain) (Python, MIT) | Local merge queue for parallel LLM agents in worktrees. | Closest relative, ahead of v0.1: batch and ordered modes, SQLite queue, `reconcile`, opt-in validation reuse, human push approval, path-scoped gates, multi-repo hub. | Single static binary; checks pinned to the target's committed config; commit-id-pinned tickets; reuse restores the exact checked commit; guarded cleanup. |
| [claude-code-merge-queue](https://github.com/funador/claude-code-merge-queue) (TypeScript, MIT) | Local merge queue for Claude Code agents. | Onboarding: `npx` init, worktree hook with numbered lanes, pre-push guard. | Harness-neutral; checks a scratch merge, not a rebase; push proof and receipts. |
| GitHub and GitLab merge queues, Mergify, bors | Forge or service merge queues. | Batching, speculative candidates, team permissions, required reviews. | No forge, account or CI service; checks run locally. |
| Ataraxy `land` | Hosted landing service. | Per-branch verdicts, culprit identification, one-command repro; remote microVM runners. | Local and account-free; no separate hosting service (pushes go to your own remote). |
| [Worktrunk](https://github.com/max-sixty/worktrunk) `wt merge` | Worktree manager with local merge. | Worktree creation, switching, listing, hooks, polished UX. | Adds queue, push and proof; complementary (`wt land`). |
| Gas Town Refinery | Merge queue inside a multi-agent workspace. | README describes batch merging and bisection; its design influenced ours (SHA pinning, proof before cleanup). We could not confirm the bisection is wired into production paths. | Standalone, not part of an orchestrator. |

Honest summary: if you need batching today, look at mergetrain. If you use Claude Code exclusively and want the quickest setup, look at claude-code-merge-queue. wheelsdown aims to be a small, strict, harness-neutral single binary whose landing and cleanup effects can be proved from Git.

## FAQ

**Does it need GitHub?** No. Any remote that accepts a normal `git push` works, including a bare repository on disk. With no `remote`, landings are local only.

**Why was my worktree kept?** `wheelsdown status --json` and the result give per-resource reasons: `--keep`, untracked or ignored files, a branch that moved after submission, or a process using the directory (often the shell you ran `land` from). Fix that, then run `wheelsdown cleanup <id>`; the text result prints that step. A ticket keeps the config it landed with, so adding a path to `[cleanup] allow_ignored` helps later landings, not that one.

**Where is the state?** In `<git-common-dir>/wheelsdown/` (tickets, logs, receipts) and `refs/wheelsdown/` (last 20 candidates, newest 50 receipts). Do not delete these by hand.

## Contributing

See [AGENTS.md](AGENTS.md) for layout, gates and safety rules, and [CHANGELOG.md](CHANGELOG.md) for release notes. Use wheelsdown to land wheelsdown.

## License

[MIT](LICENSE)
