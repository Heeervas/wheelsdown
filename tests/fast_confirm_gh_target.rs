//! Journeys for `confirm --until-local`, `[git] gh_user` / `--gh-user`, and `land --target`.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Instant;
use support::{CHECKED, Fixture, Outcome};

#[test]
fn confirm_until_local_returns_before_slow_push_finishes() {
    let fx = Fixture::new(Some(CHECKED));
    let tip = fx.branch("feat", "a.txt", "a\n");

    let held = fx.run(&["land", "feat", "--hold", "--keep", "--json"]);
    assert_eq!(held.code, 3, "{}", held.stderr);
    let id = held.field("id").to_string();

    // Slow remote receive hook simulates GitHub push latency without slowing local advance.
    let hook = fx.remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nsleep 1.5\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let t0 = Instant::now();
    let confirmed = fx.run(&["confirm", &id, "--until-local", "--json"]);
    let elapsed = t0.elapsed();
    assert_eq!(confirmed.code, 0, "{}", confirmed.stderr);
    assert_eq!(confirmed.field("outcome"), "landed_local");
    assert_eq!(confirmed.field("landed"), tip);
    assert_eq!(fx.rev("main"), tip, "local target must already be advanced");
    assert!(
        elapsed.as_millis() < 1400,
        "confirm --until-local waited for remote push ({elapsed:?})"
    );

    let done = fx.run(&["wait", &id, "--json"]);
    assert_eq!(done.code, 0, "{}", done.stderr);
    assert_eq!(done.field("outcome"), "landed");
    assert_eq!(fx.remote_main(), tip);
}

#[test]
fn gh_user_switches_account_before_network_git_and_fails_cleanly() {
    let bin_dir = tempfile::tempdir().unwrap();
    let log_path = bin_dir.path().join("gh.log");
    let fake_gh = bin_dir.path().join("gh");
    fs::write(
        &fake_gh,
        format!(
            "#!/bin/sh\necho \"$@\" >> \"{}\"\nif echo \"$@\" | grep -q 'bad-user'; then\n  echo 'not logged in as bad-user' >&2\n  exit 1\nfi\nexit 0\n",
            log_path.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&fake_gh, fs::Permissions::from_mode(0o755)).unwrap();

    let config = "target = \"main\"\nremote = \"origin\"\n[git]\ngh_user = \"alice@github.com\"\n[[checks]]\nname = \"ok\"\ncommand = \"sh {root}/check.sh\"\n";
    let fx = Fixture::new(Some(config));
    let tip = fx.branch("feat", "b.txt", "b\n");

    let path = format!(
        "{}:{}",
        bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let landed = Outcome::from(
        fx.wheelsdown(&["land", "feat", "--keep", "--json"])
            .env("PATH", &path)
            .output()
            .unwrap(),
    );
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(fx.remote_main(), tip);
    let calls = fs::read_to_string(&log_path).unwrap();
    assert!(
        calls.contains("auth switch --hostname github.com --user alice"),
        "expected gh auth switch call, got: {calls}"
    );

    let tip2 = fx.branch("bad-acct", "c.txt", "c\n");
    let failed = Outcome::from(
        fx.wheelsdown(&["land", "bad-acct", "--gh-user", "bad-user", "--json"])
            .env("PATH", &path)
            .output()
            .unwrap(),
    );
    assert_eq!(failed.code, 2, "{}", failed.stderr);
    assert!(
        failed.field("message").contains("gh auth switch failed"),
        "{}",
        failed.json
    );
    assert_ne!(fx.rev("main"), tip2);
}

#[test]
fn land_target_override_lands_onto_alternate_branch() {
    let fx = Fixture::new(Some(CHECKED));
    let main_before = fx.rev("main");
    fx.git(&fx.repo, &["branch", "release", "main"]);
    fx.git(&fx.repo, &["push", "-q", "origin", "release"]);

    let tip = fx.branch("hotfix", "fix.txt", "patched\n");
    let landed = fx.run(&["land", "hotfix", "--target", "release", "--keep", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(landed.field("outcome"), "landed");
    assert_eq!(landed.field("target"), "release");
    assert_eq!(fx.rev("release"), tip);
    assert_eq!(fx.git(&fx.remote, &["rev-parse", "release"]), tip);
    assert_eq!(fx.rev("main"), main_before, "main must stay untouched");

    let missing = fx.run(&["land", "hotfix", "--target", "does-not-exist", "--json"]);
    assert_eq!(missing.code, 2);
}
