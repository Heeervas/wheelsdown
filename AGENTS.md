# Working on wheelsdown

wheelsdown is a Rust CLI: a local, account-free landing queue for Git. Read `README.md` first; it describes the behaviour the code must keep.

## Layout

- `src/` product code; `tests/` journeys through the real binary.
  - `src/admit.rs` admission, `wait`/`confirm`/`cancel`/`resume`/`cleanup` and the observer; `src/worker.rs` the detached worker (double fork), bounded hold waits and the queue drain.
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
- Crash recovery is tested with `WHEELSDOWN_TEST_CRASH_AFTER=<point>` (`advance` after the target ref write, `push` after the remote accepted the push). A live worker holding `run.lock` keeps its startup environment; a later CLI call spawns a new worker with different env vars only once `run.lock` is free. Prefer deterministic temp-fixture hooks (such as `pre-push`) over racing backup workers, and count check runs per `$WHEELSDOWN_TIP` when a follower may start before the foreground observer returns.
- Add a test for a confirmed bug or for a data, permission, schema-version or recovery boundary. Do not add tests that mirror the code.

## Safety rules for Git effects

- Call `git` with argument arrays, never through a shell string. Ignore `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` from the caller.
- Never use `--force` or `-D` on user refs. The only forced operation is the leased delete of the landed remote branch.
- Move refs with an expected old value (compare-and-swap). Journal intent before an effect and observe Git after a failure instead of trusting a label.
- Cleanup removes only what is provably safe: when in doubt, keep and report why.
- Checks run with an allowlisted environment. Do not persist secrets in tickets, receipts or logs: route printed or saved text through `redact` (URL credentials, `env.pass` values) and keep state files `0600` in a `0700` directory.

## Landing changes to wheelsdown

- For changes touching queue ordering, locking, ticket schema, recovery or receipt reuse: review the approach before coding, and run an independent read-only code review (plus a delta check after fixes) on a committed worktree candidate before landing.
- Use wheelsdown itself: commit `wheelsdown.toml` on `main`, work in a worktree on a branch, then `wheelsdown land <branch>`. Do not merge or push `main` by hand, and never delete `refs/wheelsdown/*` or the scratch worktree.

## Releases

Treat a release as one complete sequence:

1. In one release branch landed via `wheelsdown land`, bump the version across `Cargo.toml`, `Cargo.lock`, `CHANGELOG.md`, `install.sh`, `README.md`, `README.es.md`, `README.zh-CN.md` and `llms.txt`.
2. Push an annotated tag `vX.Y.Z` on `main` (`git tag -a vX.Y.Z ...`) and wait for the GitHub Actions `release.yml` workflow to publish the Linux musl tarballs, `.sha256` checksums and attestations.
3. Install the published binary via `sh install.sh` only while local queues are idle (`wheelsdown status` shows `run lock: free` and `queue: empty`), verify `wheelsdown --version`, and refresh every installed `wheelsdown` agent skill copy from `wheelsdown skill`.
4. Whenever a release adds a ticket schema version or `wheelsdown.toml` key (under `deny_unknown_fields`), install the new binary everywhere before submitting tickets or config using the new feature so older binaries do not fail on the store.
