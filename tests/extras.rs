//! `init`, `guard`, `skill`, the `wt-land` entry point, and flaky passes.

mod support;

use std::fs;
use support::{CHECKED, Fixture};

#[test]
fn init_guard_and_wt_land_work_together() {
    let fx = Fixture::new(None);
    fs::write(fx.repo.join("Cargo.toml"), "").unwrap();
    let init = fx.run(&["init"]);
    assert_eq!(init.code, 0, "{}", init.stderr);
    let template = fs::read_to_string(fx.repo.join("wheelsdown.toml")).unwrap();
    assert!(template.contains("cargo test") && template.contains("remote = \"origin\""));
    assert_eq!(fx.run(&["init", "--json"]).code, 2, "never overwrites");

    let config = CHECKED.replace("{root}", &fx.root.to_string_lossy());
    fs::write(fx.repo.join("wheelsdown.toml"), config).unwrap();
    fx.git(&fx.repo, &["add", "wheelsdown.toml"]);
    fx.git(&fx.repo, &["commit", "-qm", "config"]);

    // The guard goes where Git looks for hooks, and refuses a direct push to the target.
    let hooks = fx.root.join("hooks");
    fx.git(
        &fx.repo,
        &["config", "core.hooksPath", &hooks.to_string_lossy()],
    );
    assert_eq!(fx.run(&["guard", "install"]).code, 0);
    assert!(hooks.join("pre-push").exists());
    let direct = fx
        .program(
            std::path::Path::new("git"),
            &["push", "-q", "origin", "main"],
        )
        .output()
        .unwrap();
    assert!(!direct.status.success(), "the guard refuses a direct push");

    // `wt-land` with no branch lands the current branch, and wheelsdown's push passes the guard.
    let pinned = fx.branch("feature", "f.txt", "f\n");
    let link = fx.root.join("wt-land");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_wheelsdown"), &link).unwrap();
    let mut wt_land = fx.program(&link, &["--json"]);
    wt_land.current_dir(fx.root.join("wt-feature"));
    let landed = support::Outcome::from(wt_land.output().unwrap());
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(landed.field("branch"), "feature");
    assert!(fx.is_ancestor(&pinned, &fx.remote_main()));

    assert_eq!(fx.run(&["guard", "uninstall"]).code, 0);
    fs::write(hooks.join("pre-push"), "#!/bin/sh\nexit 0\n").unwrap();
    assert_eq!(
        fx.run(&["guard", "install"]).code,
        2,
        "never replaces a foreign hook"
    );
    assert_eq!(
        fs::read_to_string(hooks.join("pre-push")).unwrap(),
        "#!/bin/sh\nexit 0\n"
    );
    let skill = fx.wheelsdown(&["skill"]).output().unwrap();
    assert!(String::from_utf8_lossy(&skill.stdout).starts_with("---\nname: wheelsdown"));
}

#[test]
fn a_flaky_pass_writes_no_receipt() {
    let config = CHECKED.replace("command = ", "retries = 1\ncommand = ");
    let fx = Fixture::new(Some(&config));
    fx.script("if [ ! -f \"$0.once\" ]; then touch \"$0.once\"; exit 1; fi");
    fx.branch("feature", "f.txt", "f\n");

    let checked = fx.run(&["land", "feature", "--check", "--json"]);
    assert_eq!(checked.code, 0, "{}", checked.stderr);
    assert_eq!(checked.json["flaky"], true);
    let receipts = fx.repo.join(".git/wheelsdown/receipts");
    let stored = fs::read_dir(&receipts).map_or(0, |entries| entries.count());
    assert_eq!(stored, 0);
    let landed = fx.run(&["land", "feature", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(landed.json["checks_reused"], false);
}

#[test]
fn the_guard_writes_only_plain_data_and_owns_only_its_exact_hook() {
    let config = CHECKED.replace(
        "target = \"main\"",
        "target = \"main$(touch {root}/pwned)\"",
    );
    let fx = Fixture::new(Some(&config));
    let hook = fx.repo.join(".git/hooks/pre-push");
    let refused = fx.run(&["guard", "install"]);
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert!(
        refused.stderr.contains("not a plain branch name"),
        "{}",
        refused.stderr
    );
    assert!(!hook.exists());
    assert!(!fx.marker("pwned").exists());

    // The version line alone does not make a hook ours.
    let foreign = "#!/bin/sh\n# wheelsdown guard v1 (wheelsdown 0.1.0)\ntarget='main'\ncurl x\n";
    fs::write(&hook, foreign).unwrap();
    let uninstall = fx.run(&["guard", "uninstall"]);
    assert_eq!(uninstall.code, 2, "{}", uninstall.stderr);
    assert!(
        uninstall.stderr.contains("not written by wheelsdown"),
        "{}",
        uninstall.stderr
    );
    assert_eq!(fs::read_to_string(&hook).unwrap(), foreign);
}
