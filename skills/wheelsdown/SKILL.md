---
name: wheelsdown
description: Land finished work on the target branch (main) with the wheelsdown CLI instead of merging or pushing by hand. Use when a branch or worktree is ready to integrate, when you need check evidence before review (`--check`), or when a `wheelsdown wait <id>` command was printed and a shell call timed out.
---

# Landing with wheelsdown

wheelsdown is a local landing queue for Git. It queues your branch, merges it onto the current target in a private scratch worktree, runs the project's checks on that exact candidate, fast-forwards the target, pushes, proves the push arrived, and retires the branch's worktree and branches when that is provably safe.

## Rules

- Land with `wheelsdown land`. Never merge into, reset or push the target branch (usually `main`) by hand, and never use `--force` on it.
- Commit everything on your branch first. Only committed work is landed; the branch tip is pinned when you submit.
- Never delete or edit `refs/wheelsdown/*`, `<git-common-dir>/wheelsdown/` or the scratch worktree (`.worktrees/wheelsdown`). Do not run checks there yourself.
- Do not edit `wheelsdown.toml` in your branch to make checks pass: checks come from the target's committed copy.
- Do not commit to the target branch while a land runs. If the target moves after the checks pass, wheelsdown merges again and reruns every check, and a `--check` result can no longer be reused. The exception is a commit only in paths the target's `wheelsdown.toml` lists in `[receipts] irrelevant_paths` (such as task notes): the passing result is kept. Never mix those files with other changes in one commit.

## Commands

```sh
wheelsdown land <branch> --json           # queue, check, land, push, clean up
wheelsdown land <branch> --check --json   # run the checks only; lands nothing
wheelsdown land <branch> --keep --json    # land but keep the worktree and branches
wheelsdown wait <id>                      # attach to a ticket again
wheelsdown resume <id>                    # retry a push that did not arrive
wheelsdown cleanup <id>                   # finish cleanup of a verified landing
wheelsdown status --json                  # queue, lock holder, recent results
```

Without `<branch>`, `land` uses the current branch. Add `--note "<why>"` to name the merge commit. `wait`, `resume` and `cleanup` take `--json` too.

## Workflow

1. Commit your work. Run `wheelsdown land <branch> --check --json` when a reviewer needs evidence: it runs the real checks on the real candidate, and the later `land` can reuse the result when nothing it depends on changed (a flaky pass or changed inputs run the checks again).
2. Run `wheelsdown land <branch> --json`. The ticket id and a `wheelsdown wait <id>` command are printed on stderr immediately.
3. Read the JSON object on stdout. Report the outcome, the ticket id and, on failure, the failing check and its log path. Do not paraphrase a failure as success.

## Shell timeouts

Your shell call may be killed while the land is running. Killing the CLI never stops the land. Run the printed `wheelsdown wait <id>` (same ticket, not a new submission). Exit code 3 means the observer detached and the land is still going: wait again.

## Exit codes

| Code | Meaning | What to do |
|---|---|---|
| 0 | Landed (or checks passed with `--check`) | Done. Report it. |
| 1 | Refused: conflict, failed checks, or diverged target | Read the JSON `failure` and `fix`. Fix on your branch, commit, land again. A conflict needs a merge or rebase of the target into your branch. |
| 2 | Usage, config or local error | Read `fix`. A missing `wheelsdown.toml` on the target means run `wheelsdown init`, commit it on the target through the owner, then land. Ask rather than using `--bootstrap`. |
| 3 | Pending: the observer detached, or the ticket waits for resume | Run the command in the JSON `again` field (`wheelsdown wait <id>`, or `wheelsdown resume <id>`). |
| 4 | Landed locally, delivery not proven | The local target has your work; wheelsdown could not prove the remote has it (it may or may not). Run `wheelsdown resume <id>`, which reads the remote back first. Do not push by hand. If the message says the remote changed `wheelsdown.toml`, report it: resuming runs the new checks. |

## Worktrees

Cleanup decides on your worktree, local branch and remote branch together after a verified landing: all three are removed only when all are provably safe and nothing uses them. Removal is a sequence of Git steps, not atomic; `wheelsdown cleanup <id>` finishes an interrupted one and keeps anything that changed since. While you still work in the worktree, pass `--keep`, and land without it at the end, or run `wheelsdown cleanup <id>` later. A shell or editor whose working directory is inside the worktree counts as use, so landing from inside it usually keeps it; run `wheelsdown cleanup <id>` from elsewhere when you are done. If cleanup reports `kept` with a reason, that is safe behaviour, not a failure: leave the resources alone and report the reason. Never remove them by hand (`rm -rf`, `git worktree remove --force`); once the owner has resolved the reason, `wheelsdown cleanup <id>` retires them. A path that is always safe to delete, such as generated reports, can be listed in `[cleanup] allow_ignored` on the target so later landings do not keep a worktree for it. If you start a fresh task, create a new branch and worktree rather than reusing a landed one.

## Reading results

The JSON result carries the ticket id, mode, outcome, the pinned and landed commit ids, `attempts` (more than 1 means the target moved outside the queue after the checks passed, so wheelsdown integrated again), whether checks were reused from an earlier ticket (`reused_candidate` names the commit they ran on when the target moved since, only in irrelevant paths), a per-resource cleanup report (`removed`, `kept` or `absent`, with reasons) and, on failure, the failing check, its exit code, the last lines of output, the log path and a repro command. Non-final results carry an `again` command to continue. Quote these rather than guessing.
