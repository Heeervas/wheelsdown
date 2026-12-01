# Working on wheelsdown

wheelsdown is a Rust CLI: a local, account-free landing queue for Git. Read `README.md` first; it describes the behaviour the code must keep.

## Layout

- `src/` product code; `tests/` journeys through the real binary.
  - `src/admit.rs` admission, `wait`/`resume`/`cleanup` re-queueing and the observer; `src/worker.rs` the detached worker (double fork) and the queue drain.
  - `src/pipeline/` one ticket's stages: `integrate`, `checking`, `receipt`, `advance`, `deliver`, `cleanup`; `mod.rs` owns the run, recovery and the terminal record.
  - `src/store.rs` ticket files, receipts and the locks; `src/git.rs` and `src/proc.rs` every child process.
- `skills/wheelsdown/SKILL.md` the agent skill, embedded in the binary by `wheelsdown skill`. Keep it free of relative links.
- `assets/` icon and social preview. `install.sh` release installer. `.github/workflows/` CI and release.
- Runtime state lives in `<git-common-dir>/wheelsdown/`, never in the repository tree.
- `tasks/` is git-ignored: maintainers may keep private task notes there (board, roadmap, brainstorm and task records). `tasks/archive/` is history; read it only when asked.

## Gates

Run all three before proposing a change:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI additionally uses `--locked`. Keep the pinned formatter and lint settings; do not silence a lint to get green.

## Tests

- Prefer one journey per behaviour through the real binary on a temporary repository with a bare remote as `origin`.
- Isolate every test: temp `HOME`, `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`, and no network. Never touch the developer's repositories, hooks or credentials.
- Crash recovery is tested with `WHEELSDOWN_TEST_CRASH_AFTER=<point>` (`advance` after the target ref write, `push` after the remote accepted the push).
- Add a test for a confirmed bug or for a data, permission or recovery boundary. Do not add tests that mirror the code.

## Safety rules for Git effects

- Call `git` with argument arrays, never through a shell string. Ignore `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` from the caller.
- Never use `--force` or `-D` on user refs. The only forced operation is the leased delete of the landed remote branch.
- Move refs with an expected old value (compare-and-swap). Journal intent before an effect and observe Git after a failure instead of trusting a label.
- Cleanup removes only what is provably safe: when in doubt, keep and report why.
- Checks run with an allowlisted environment. Do not persist secrets in tickets, receipts or logs: route printed or saved text through `redact` (URL credentials, `env.pass` values) and keep state files `0600` in a `0700` directory.

## Landing changes to wheelsdown

Use wheelsdown itself: commit `wheelsdown.toml` on `main`, work in a worktree on a branch, then `wheelsdown land <branch>`. Do not merge or push `main` by hand, and never delete `refs/wheelsdown/*` or the scratch worktree.

## Releases

Tag `vX.Y.Z`; the release workflow builds the Linux musl tarballs with checksums. Update `CHANGELOG.md` and the version pinned in `install.sh` and the README in the same change.
