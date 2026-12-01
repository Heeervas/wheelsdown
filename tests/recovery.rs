//! Recovery from Git effects, the orphaned-check lock, and guarded cleanup.

mod support;

use std::fs;
use std::process::Command;
use support::{CHECKED, Fixture};

/// Logs every ref a push sends to `main`, so tests can count pushes of the target.
fn count_target_pushes(fx: &Fixture) {
    let hook = fx.repo.join(".git/hooks/pre-push");
    let log = fx.root.join("pushes");
    let body = format!(
        "#!/bin/sh\nwhile read l lo r ro; do [ \"$r\" = refs/heads/main ] && echo \"$lo\" >> {}; done\nexit 0\n",
        log.display()
    );
    fs::write(&hook, body).unwrap();
    Command::new("chmod").arg("+x").arg(&hook).status().unwrap();
}

fn target_pushes(fx: &Fixture) -> usize {
    fs::read_to_string(fx.root.join("pushes")).map_or(0, |text| text.lines().count())
}

/// Submits with a crash injected after `point`, then waits for the worker to die there.
fn land_and_crash(fx: &Fixture, branch: &str, point: &str, phase: &str) -> String {
    let child = fx.spawn(
        &["land", branch, "--no-wait", "--json"],
        &[("WHEELSDOWN_TEST_CRASH_AFTER", point)],
    );
    let admitted = support::Outcome::from(child.wait_with_output().unwrap());
    let id = admitted.field("id").to_string();
    fx.wait_until("the worker crashed", || {
        fx.lock_holders() == 0 && fx.ticket(&id)["phase"] == phase
    });
    assert_eq!(
        fx.ticket(&id)["state"],
        "running",
        "nothing journaled the effect"
    );
    id
}

#[test]
fn resume_observes_effects_instead_of_repeating_them() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script("echo run >> \"$0.runs\"");
    count_target_pushes(&fx);
    let runs = || fs::read_to_string(fx.root.join("check.sh.runs")).unwrap();

    // Crash right after the local ref write: resume pushes without re-merging or rechecking.
    fx.branch("first", "a.txt", "a\n");
    let id = land_and_crash(&fx, "first", "advance", "advancing");
    let candidate = fx.ticket(&id)["candidate"].as_str().unwrap().to_string();
    assert_eq!(fx.rev("main"), candidate, "the ref write happened");
    assert_eq!(target_pushes(&fx), 0);
    let resumed = fx.run(&["resume", &id, "--json"]);
    assert_eq!(resumed.code, 0, "{}", resumed.stderr);
    assert_eq!(resumed.field("landed"), candidate);
    assert_eq!(fx.remote_main(), candidate);
    assert_eq!(runs(), "run\n");
    assert_eq!(target_pushes(&fx), 1);

    // Crash right after the remote accepted the push: resume verifies, never pushes again.
    fx.branch("second", "b.txt", "b\n");
    let id = land_and_crash(&fx, "second", "push", "pushing");
    let candidate = fx.ticket(&id)["candidate"].as_str().unwrap().to_string();
    assert_eq!(fx.remote_main(), candidate, "the remote accepted the push");
    let resumed = fx.run(&["resume", &id, "--json"]);
    assert_eq!(resumed.code, 0, "{}", resumed.stderr);
    assert_eq!(resumed.field("landed"), candidate);
    assert_eq!(target_pushes(&fx), 2, "one push per landing");
    // A repeated push of the same commit would be a silent no-op for Git; the journal shows
    // that recovery read the remote back instead of pushing again.
    let log = fs::read_to_string(fx.repo.join(".git/wheelsdown/logs/worker.log")).unwrap();
    let pushes = log.matches(&format!("[{id}] pushing\n")).count();
    assert_eq!(pushes, 1, "{log}");
    assert_eq!(runs(), "run\nrun\n");
    assert_eq!(resumed.json["cleanup"]["worktree"]["status"], "removed");
    assert!(!fx.root.join("wt-second").exists());
}

#[test]
fn an_orphaned_check_holds_the_queue_until_it_exits() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script(
        "echo run >> \"$0.runs\"
         touch \"$0.started\"
         while [ ! -f \"$0.go\" ]; do sleep 0.05; done",
    );
    let pinned = fx.branch("feature", "f.txt", "f\n");
    let admitted = fx.run(&["land", "feature", "--no-wait", "--json"]);
    let id = admitted.field("id").to_string();
    fx.wait_for("check.sh.started");

    let worker = fx.ticket(&id)["worker_pid"].as_u64().unwrap().to_string();
    Command::new("kill")
        .args(["-KILL", &worker])
        .status()
        .unwrap();
    // The orphaned check still holds the run lock: a new worker cannot start recovery.
    assert!(fx.lock_holders() > 0);
    let blocked = fx.run(&["wait", &id, "--wait-timeout", "1", "--json"]);
    assert_eq!(blocked.code, 3, "{}", blocked.stderr);
    assert_eq!(fx.ticket(&id)["state"], "running");

    fx.touch("check.sh.go");
    fx.wait_until("the orphan released the lock", || fx.lock_holders() == 0);
    let result = fx.run(&["wait", &id, "--json"]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert!(fx.is_ancestor(&pinned, &fx.rev("main")));
    let runs = fs::read_to_string(fx.root.join("check.sh.runs")).unwrap();
    assert_eq!(
        runs, "run\nrun\n",
        "recovery rechecked; the target had not moved"
    );
}

#[test]
fn cleanup_keeps_all_three_unless_provably_safe() {
    let fx = Fixture::new(Some(CHECKED));
    let statuses = |result: &support::Outcome| -> Vec<String> {
        ["worktree", "branch", "remote_branch"]
            .iter()
            .map(|name| {
                result.json["cleanup"][name]["status"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    };

    // A process working inside the slice keeps everything; `cleanup <id>` retires it later.
    fx.branch("busy", "busy.txt", "x\n");
    fx.git(&fx.root.join("wt-busy"), &["push", "-q", "origin", "busy"]);
    let mut session = Command::new("sleep")
        .arg("60")
        .current_dir(fx.root.join("wt-busy"))
        .spawn()
        .unwrap();
    let busy = fx.run(&["land", "busy", "--json"]);
    assert_eq!(busy.code, 0, "{}", busy.stderr);
    assert_eq!(statuses(&busy), ["kept", "kept", "kept"]);
    let reason = busy.json["cleanup"]["worktree"]["reason"].as_str().unwrap();
    assert!(reason.contains(&session.id().to_string()), "{reason}");
    session.kill().unwrap();
    session.wait().unwrap();
    let retired = fx.run(&["cleanup", busy.field("id"), "--json"]);
    assert_eq!(retired.code, 0, "{}", retired.stderr);
    assert_eq!(statuses(&retired), ["removed", "removed", "removed"]);
    assert!(!fx.root.join("wt-busy").exists());
    assert!(fx.git(&fx.remote, &["branch", "--list", "busy"]).is_empty());

    // An untracked file keeps everything.
    fx.branch("dirty", "dirty.txt", "x\n");
    fs::write(fx.root.join("wt-dirty/notes.txt"), "unsaved\n").unwrap();
    let dirty = fx.run(&["land", "dirty", "--json"]);
    assert_eq!(dirty.code, 0, "{}", dirty.stderr);
    assert_eq!(statuses(&dirty), ["kept", "kept", "absent"]);
    assert!(fx.root.join("wt-dirty/notes.txt").exists());

    // An edit Git hides (assume-unchanged) keeps everything: its bytes cannot be verified.
    fx.branch("hidden", "settings.txt", "shared\n");
    let hidden = fx.root.join("wt-hidden");
    fx.git(
        &hidden,
        &["update-index", "--assume-unchanged", "settings.txt"],
    );
    fs::write(hidden.join("settings.txt"), "local only\n").unwrap();
    let kept_hidden = fx.run(&["land", "hidden", "--json"]);
    assert_eq!(kept_hidden.code, 0, "{}", kept_hidden.stderr);
    assert_eq!(statuses(&kept_hidden), ["kept", "kept", "absent"]);
    assert_eq!(
        fs::read_to_string(hidden.join("settings.txt")).unwrap(),
        "local only\n"
    );

    // --keep keeps all; a branch that moved afterwards is kept by a later cleanup.
    fx.branch("kept", "kept.txt", "x\n");
    let kept = fx.run(&["land", "kept", "--keep", "--json"]);
    assert_eq!(kept.code, 0, "{}", kept.stderr);
    assert_eq!(kept.json["cleanup"]["branch"]["reason"], "--keep");
    let moved = fx.commit("kept", "more.txt", "more\n");
    let retry = fx.run(&["cleanup", kept.field("id"), "--json"]);
    assert_eq!(retry.code, 0, "{}", retry.stderr);
    assert_eq!(statuses(&retry), ["kept", "kept", "absent"]);
    assert_eq!(fx.rev("kept"), moved);
}

#[test]
fn a_cleanup_retry_keeps_a_worktree_it_did_not_journal() {
    let fx = Fixture::new(Some(CHECKED));
    fx.branch("feature", "f.txt", "f\n");
    // The first attempt removes the worktree, then dies before deleting the branch.
    let id = land_and_crash(&fx, "feature", "worktree-remove", "verified");
    assert!(!fx.root.join("wt-feature").exists());
    // Meanwhile someone checks the branch out again somewhere else.
    let replacement = fx.root.join("again");
    let path = replacement.to_string_lossy().to_string();
    fx.git(&fx.repo, &["worktree", "add", "-q", &path, "feature"]);

    let result = fx.run(&["wait", &id, "--json"]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(result.field("outcome"), "landed");
    assert_eq!(result.json["cleanup"]["worktree"]["status"], "kept");
    assert_eq!(result.json["cleanup"]["branch"]["status"], "kept");
    assert!(replacement.join("f.txt").exists());
    assert!(
        !fx.git(&fx.repo, &["branch", "--list", "feature"])
            .is_empty()
    );
}

#[test]
fn a_delayed_cleanup_keeps_a_slice_the_target_rolled_back() {
    let fx = Fixture::new(Some(&CHECKED.replace("remote = \"origin\"\n", "")));
    let before = fx.rev("main");
    let tip = fx.branch("undone", "undone.txt", "x\n");
    let kept = fx.run(&["land", "undone", "--keep", "--json"]);
    assert_eq!(kept.code, 0, "{}", kept.stderr);
    // The user rolls the local target back: the slice's work now lives only in its branch.
    fx.git(&fx.repo, &["reset", "-q", "--hard", &before]);

    let cleanup = fx.run(&["cleanup", kept.field("id"), "--json"]);
    assert_eq!(cleanup.code, 0, "{}", cleanup.stderr);
    for name in ["worktree", "branch"] {
        let resource = &cleanup.json["cleanup"][name];
        assert_eq!(resource["status"], "kept", "{name}: {resource}");
        let reason = resource["reason"].as_str().unwrap();
        assert!(
            reason.contains("no longer contains the landed commit"),
            "{reason}"
        );
    }
    assert!(fx.root.join("wt-undone/undone.txt").exists());
    assert_eq!(fx.rev("undone"), tip);
}

#[test]
fn a_slice_kept_for_an_ignored_file_says_how_to_retire_it() {
    let fx = Fixture::new(Some(CHECKED));
    let exclude = fx.repo.join(".git/info/exclude");
    let mut patterns = fs::read_to_string(&exclude).unwrap_or_default();
    patterns.push_str("out/\n");
    fs::write(&exclude, patterns).unwrap();
    fx.branch("built", "built.txt", "x\n");
    let output = fx.root.join("wt-built/out");
    fs::create_dir_all(&output).unwrap();
    fs::write(output.join("report.txt"), "generated\n").unwrap();

    let landed = fx.run(&["land", "built", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(landed.json["cleanup"]["worktree"]["status"], "kept");
    let id = landed.field("id");
    let text = fx.wheelsdown(&["wait", id]).output().unwrap();
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(
        stdout.contains(&format!(
            "next: delete that ignored file, then run `wheelsdown cleanup {id}`"
        )),
        "{stdout}"
    );

    // Following the hint retires the slice.
    fs::remove_dir_all(&output).unwrap();
    let retired = fx.run(&["cleanup", id, "--json"]);
    assert_eq!(retired.code, 0, "{}", retired.stderr);
    assert_eq!(retired.json["cleanup"]["worktree"]["status"], "removed");
    assert_eq!(retired.json["cleanup"]["branch"]["status"], "removed");
    assert!(!fx.root.join("wt-built").exists());
}
