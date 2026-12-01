//! Landing journeys through the real binary.

mod support;

use std::fs;
use support::{CHECKED, Fixture};

#[test]
fn remote_first_landing_reuses_receipts_and_retires_the_slice() {
    let fx = Fixture::new(Some(CHECKED));
    let local_base = fx.rev("main");
    // Someone else delivered a code change that local main does not have yet.
    let other = fx.root.join("other");
    let other_path = other.to_string_lossy().to_string();
    fx.git(
        &fx.root,
        &["clone", "-q", &fx.remote.to_string_lossy(), &other_path],
    );
    fs::write(other.join("code.rs"), "fn main() {}\n").unwrap();
    fx.git(&other, &["add", "code.rs"]);
    fx.git(&other, &["commit", "-qm", "code"]);
    fx.git(&other, &["push", "-q", "origin", "main"]);
    let remote_tip = fx.remote_main();
    let pinned = fx.branch("docs", "notes.md", "only markdown\n");
    fx.git(&fx.root.join("wt-docs"), &["push", "-q", "origin", "docs"]);
    fx.script(
        "echo run >> \"$0.runs\"
         git diff --name-only \"$WHEELSDOWN_BASE\" \"$WHEELSDOWN_CANDIDATE\" > \"$0.diff\"
         echo \"$WHEELSDOWN_BASE $WHEELSDOWN_INTEGRATION_BASE\" > \"$0.bases\"",
    );

    // A different note is a different merge intent: its receipt is not reused.
    let other_note = fx.run(&["land", "docs", "--check", "--note", "other", "--json"]);
    assert_eq!(other_note.code, 0, "{}", other_note.stderr);
    let checked = fx.run(&["land", "docs", "--check", "--note", "docs", "--json"]);
    assert_eq!(checked.json["checks_reused"], false);
    assert_eq!(checked.code, 0, "{}", checked.stderr);
    assert_eq!(checked.field("outcome"), "checked");
    assert_eq!(
        fx.rev("main"),
        local_base,
        "--check does not move the target"
    );

    let landed = fx.run(&["land", "docs", "--note", "docs", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(landed.field("outcome"), "landed");
    assert_eq!(landed.field("pinned"), pinned);
    // The landing restores the exact merge commit the --check run passed on.
    assert_eq!(landed.field("reused_from"), checked.field("id"));
    assert_eq!(landed.field("landed"), checked.field("candidate"));
    let runs = fs::read_to_string(fx.root.join("check.sh.runs")).unwrap();
    assert_eq!(runs, "run\nrun\n", "the landing ran no checks");
    let tip = fx.rev("main");
    assert_eq!(landed.field("landed"), tip);
    assert_eq!(fx.remote_main(), tip, "delivered to the push endpoint");
    assert!(fx.is_ancestor(&remote_tip, &tip) && fx.is_ancestor(&pinned, &tip));
    assert_eq!(
        fx.git(&fx.repo, &["log", "-1", "--format=%s", "main"]),
        "Merge docs: docs"
    );
    let bases = fs::read_to_string(fx.root.join("check.sh.bases")).unwrap();
    assert_eq!(bases.trim(), format!("{local_base} {remote_tip}"));
    let diff = fs::read_to_string(fx.root.join("check.sh.diff")).unwrap();
    assert!(
        diff.contains("code.rs") && diff.contains("notes.md"),
        "{diff}"
    );
    for resource in ["worktree", "branch", "remote_branch"] {
        assert_eq!(
            landed.json["cleanup"][resource]["status"], "removed",
            "{resource}"
        );
    }
    assert!(!fx.root.join("wt-docs").exists());
    assert!(fx.git(&fx.repo, &["branch", "--list", "docs"]).is_empty());
    assert!(fx.git(&fx.remote, &["branch", "--list", "docs"]).is_empty());
}

#[test]
fn queued_tickets_keep_their_pinned_commit_and_frozen_environment() {
    let config = format!("{CHECKED}\n[env]\npass = [\"FOO\"]\n");
    let fx = Fixture::new(Some(&config));
    fx.script(
        "echo \"$FOO $WHEELSDOWN_TIP\" >> \"$0.env\"
         touch \"$0.started-$FOO\"
         while [ ! -f \"$0.go\" ]; do sleep 0.05; done",
    );
    let first = fx.branch("first", "a.txt", "a\n");
    let pinned = fx.branch("second", "b.txt", "b\n");

    // The first ticket's worker holds the queue inside its check.
    let holder = fx.spawn(&["land", "first", "--json"], &[("FOO", "a")]);
    fx.wait_for("check.sh.started-a");
    let queued = fx.spawn(&["land", "second", "--no-wait", "--json"], &[("FOO", "b")]);
    let queued = support::Outcome::from(queued.wait_with_output().unwrap());
    assert_eq!(queued.code, 3, "{}", queued.stderr);
    assert_eq!(queued.field("outcome"), "pending");
    let id = queued.field("id").to_string();
    assert_eq!(queued.field("again"), format!("wheelsdown wait {id}"));
    // Same intent attaches instead of queueing a duplicate.
    let again = support::Outcome::from(
        fx.spawn(&["land", "second", "--no-wait", "--json"], &[("FOO", "b")])
            .wait_with_output()
            .unwrap(),
    );
    assert_eq!(again.field("id"), id);
    // The source moves while queued.
    let newer = fx.commit("second", "b.txt", "newer\n");

    fx.touch("check.sh.go");
    let first_result = support::Outcome::from(holder.wait_with_output().unwrap());
    assert_eq!(first_result.code, 0, "{}", first_result.stderr);
    let second_result = fx.run(&["wait", &id, "--json"]);
    assert_eq!(second_result.code, 0, "{}", second_result.stderr);
    assert_eq!(second_result.field("pinned"), pinned);

    let main = fx.rev("main");
    assert!(fx.is_ancestor(&first, &main) && fx.is_ancestor(&pinned, &main));
    assert!(
        !fx.is_ancestor(&newer, &main),
        "only the pinned commit lands"
    );
    assert_eq!(
        fx.rev("second"),
        newer,
        "the newer commit stays on the branch"
    );
    assert_eq!(fx.remote_main(), main);
    // The second ticket was drained by the first submitter's worker, with its own FOO.
    let env = fs::read_to_string(fx.root.join("check.sh.env")).unwrap();
    assert_eq!(env, format!("a {first}\nb {pinned}\n"));
}

#[test]
fn concurrent_submissions_complete_after_a_failed_head() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script(
        "touch \"$0.started\"
         while [ ! -f \"$0.go\" ]; do sleep 0.05; done
         if [ -f bad.txt ]; then echo 'bad.txt is not allowed'; exit 7; fi",
    );
    fx.branch("bad", "bad.txt", "x\n");
    let good = fx.branch("good", "good.txt", "x\n");
    let other = fx.branch("other", "other.txt", "x\n");

    let bad = fx.spawn(&["land", "bad", "--json"], &[]);
    fx.wait_for("check.sh.started");
    let good_child = fx.spawn(&["land", "good", "--json"], &[]);
    let other_child = fx.spawn(&["land", "other", "--json"], &[]);
    fx.touch("check.sh.go");

    let bad = support::Outcome::from(bad.wait_with_output().unwrap());
    assert_eq!(bad.code, 1, "{}", bad.stderr);
    assert_eq!(bad.field("outcome"), "refused");
    let failure = &bad.json["failure"];
    assert_eq!(failure["check"], "check");
    assert_eq!(failure["exit_code"], 7);
    assert!(
        failure["last_lines"]
            .to_string()
            .contains("bad.txt is not allowed")
    );
    assert!(fs::metadata(failure["log"].as_str().unwrap()).is_ok());
    let candidate = bad.field("candidate");
    let repro = failure["repro"].as_str().unwrap();
    assert!(repro.contains(candidate), "{repro}");
    assert!(
        repro.starts_with("d=$(mktemp -d) && ") && !repro.contains("wheelsdown-repro"),
        "{repro}"
    );
    let kept = fx.git(
        &fx.repo,
        &[
            "rev-parse",
            &format!("refs/wheelsdown/candidates/{}", bad.field("id")),
        ],
    );
    assert_eq!(kept, candidate);

    for child in [good_child, other_child] {
        let result = support::Outcome::from(child.wait_with_output().unwrap());
        assert_eq!(result.code, 0, "{}", result.stderr);
    }
    let main = fx.rev("main");
    assert!(fx.is_ancestor(&good, &main) && fx.is_ancestor(&other, &main));
    assert!(
        !fx.git(&fx.repo, &["ls-tree", "--name-only", "main"])
            .contains("bad.txt")
    );
    let status = fx.run(&["status", "--json"]);
    assert_eq!(status.json["queue"].as_array().unwrap().len(), 0);
    assert_eq!(status.json["recent"].as_array().unwrap().len(), 3);
}

#[test]
fn a_moved_remote_gets_one_merged_retry() {
    let fx = Fixture::new(Some(CHECKED));
    let other = fx.root.join("other");
    let other_path = other.to_string_lossy().to_string();
    fx.git(
        &fx.root,
        &["clone", "-q", &fx.remote.to_string_lossy(), &other_path],
    );
    fs::write(other.join("late.txt"), "late\n").unwrap();
    fx.git(&other, &["add", "late.txt"]);
    fx.git(&other, &["commit", "-qm", "late"]);
    let late = fx.git(&other, &["rev-parse", "HEAD"]);
    // The first check run pushes `late`, so the remote moves between integration and push.
    fx.script(&format!(
        "if [ ! -f \"$0.moved\" ]; then touch \"$0.moved\"; git -C {other_path} push -q origin main; fi"
    ));
    let pinned = fx.branch("feature", "f.txt", "f\n");

    // Submitted from the branch's own linked worktree, with no branch argument.
    let mut land = fx.wheelsdown(&["land", "--json"]);
    land.current_dir(fx.root.join("wt-feature"));
    let result = support::Outcome::from(land.output().unwrap());
    assert_eq!(result.code, 0, "{}", result.stderr);
    let main = fx.rev("main");
    assert_eq!(result.field("landed"), main);
    assert_eq!(fx.remote_main(), main);
    assert!(fx.is_ancestor(&late, &main) && fx.is_ancestor(&pinned, &main));
    assert_eq!(
        fx.git(&fx.repo, &["log", "-1", "--format=%s", "main"]),
        "Merge origin/main"
    );
}

#[test]
fn an_unreachable_push_endpoint_is_push_unconfirmed() {
    let fx = Fixture::new(Some(CHECKED));
    let missing = fx.root.join("missing.git").to_string_lossy().to_string();
    fx.git(&fx.repo, &["config", "remote.origin.pushurl", &missing]);
    let before = fx.remote_main();
    let pinned = fx.branch("feature", "f.txt", "f\n");

    let result = fx.run(&["land", "feature", "--json"]);
    assert_eq!(result.code, 4, "{}", result.stderr);
    assert_eq!(result.field("outcome"), "push_unconfirmed");
    let id = result.field("id");
    assert_eq!(result.field("again"), format!("wheelsdown resume {id}"));
    assert_eq!(result.field("landed"), fx.rev("main"));
    assert!(fx.is_ancestor(&pinned, &fx.rev("main")));
    assert_eq!(fx.remote_main(), before);
    assert_eq!(result.json["cleanup"]["branch"]["status"], "kept");

    // Once the endpoint works again, `resume` reads it back and delivers the same landing.
    fx.git(&fx.repo, &["config", "--unset", "remote.origin.pushurl"]);
    let resumed = fx.run(&["resume", id, "--json"]);
    assert_eq!(resumed.code, 0, "{}", resumed.stderr);
    assert_eq!(resumed.field("outcome"), "landed");
    assert_eq!(fx.remote_main(), result.field("landed"));
}

#[test]
fn the_target_worktree_keeps_ignored_files_and_unrelated_edits() {
    let fx = Fixture::new(Some(&CHECKED.replace("remote = \"origin\"\n", "")));
    fs::write(fx.repo.join(".gitignore"), "secret.txt\n").unwrap();
    fx.git(&fx.repo, &["add", ".gitignore"]);
    fx.git(&fx.repo, &["commit", "-qm", "ignore secret"]);
    fs::write(fx.repo.join("secret.txt"), "precious\n").unwrap();
    let before = fx.rev("main");
    fx.branch("sneaky", "secret.txt", "tracked now\n");

    let refused = fx.run(&["land", "sneaky", "--json"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert_eq!(refused.field("outcome"), "refused");
    assert_eq!(
        fs::read_to_string(fx.repo.join("secret.txt")).unwrap(),
        "precious\n"
    );
    assert_eq!(fx.rev("main"), before);

    fs::write(fx.repo.join("README.md"), "local edit\n").unwrap();
    let pinned = fx.branch("fine", "fine.txt", "fine\n");
    let landed = fx.run(&["land", "fine", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(
        fx.rev("main"),
        pinned,
        "fast-forward in the target's worktree"
    );
    assert_eq!(
        fs::read_to_string(fx.repo.join("README.md")).unwrap(),
        "local edit\n"
    );
    assert_eq!(
        fs::read_to_string(fx.repo.join("fine.txt")).unwrap(),
        "fine\n"
    );
}

#[test]
fn killing_the_submitter_does_not_stop_the_landing() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script(
        "echo run >> \"$0.runs\"
         touch \"$0.started\"
         while [ ! -f \"$0.go\" ]; do sleep 0.05; done",
    );
    let pinned = fx.branch("feature", "f.txt", "f\n");

    let detached = fx.run(&["land", "feature", "--wait-timeout", "1", "--json"]);
    assert_eq!(detached.code, 3, "{}", detached.stderr);
    let id = detached.field("id").to_string();
    assert!(detached.stderr.contains(&format!("wheelsdown wait {id}")));
    fx.wait_for("check.sh.started");

    // The submitting `land`, killed with its whole process group mid-check, as a harness would.
    let other = fx.branch("other", "o.txt", "o\n");
    let mut submitter = fx.wheelsdown(&["land", "other"]);
    submitter.stderr(std::process::Stdio::null());
    std::os::unix::process::CommandExt::process_group(&mut submitter, 0);
    let mut submitter = submitter.spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    let group = format!("-{}", submitter.id());
    std::process::Command::new("kill")
        .args(["-KILL", "--", &group])
        .status()
        .unwrap();
    assert!(!submitter.wait().unwrap().success());

    fx.touch("check.sh.go");
    let result = fx.run(&["wait", &id, "--json"]);
    assert_eq!(result.code, 0, "{}", result.stderr);
    assert_eq!(result.field("outcome"), "landed");
    let status = fx.run(&["status", "--json"]);
    // The killed submitter's ticket may be queued or already done; find it either way.
    let tickets = [&status.json["queue"], &status.json["recent"]];
    let queued = tickets
        .iter()
        .flat_map(|list| list.as_array().unwrap())
        .find(|ticket| ticket["branch"] == "other")
        .map(|ticket| ticket["id"].as_str().unwrap().to_string())
        .expect("the killed submitter's ticket was admitted");
    let second = fx.run(&["wait", &queued, "--json"]);
    assert_eq!(second.code, 0, "{}", second.stderr);
    let main = fx.rev("main");
    assert!(fx.is_ancestor(&pinned, &main) && fx.is_ancestor(&other, &main));
    let runs = fs::read_to_string(fx.root.join("check.sh.runs")).unwrap();
    assert_eq!(runs, "run\nrun\n", "each ticket checked exactly once");
}

#[test]
fn a_check_timeout_kills_its_process_group() {
    let config = CHECKED.replace("command = ", "timeout = 1\ncommand = ");
    let fx = Fixture::new(Some(&config));
    fx.script("sleep 60 & echo $! > \"$0.pid\"\nsleep 60");
    fx.branch("feature", "f.txt", "f\n");

    let result = fx.run(&["land", "feature", "--json"]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert_eq!(result.json["failure"]["timed_out"], true);
    let pid = fs::read_to_string(fx.root.join("check.sh.pid")).unwrap();
    let proc_entry = format!("/proc/{}", pid.trim());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while fs::metadata(&proc_entry).is_ok() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        fs::metadata(&proc_entry).is_err(),
        "background job survived the timeout"
    );
}

#[test]
fn drift_during_checks_is_refused_after_one_recheck() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script("echo run >> \"$0.runs\"\necho drift >> README.md");
    fx.branch("feature", "f.txt", "f\n");
    let before = fx.rev("main");

    let result = fx.run(&["land", "feature", "--json"]);
    assert_eq!(result.code, 1, "{}", result.stderr);
    assert!(
        result.field("message").contains("no stale green"),
        "{}",
        result.field("message")
    );
    assert_eq!(
        fs::read_to_string(fx.root.join("check.sh.runs")).unwrap(),
        "run\nrun\n"
    );
    assert_eq!(fx.rev("main"), before);
}

#[test]
fn admission_and_configuration_errors_carry_a_fix() {
    let fx = Fixture::new(None);
    let pinned = fx.branch("feature", "f.txt", "f\n");

    let wrong_tip = fx.run(&["land", "feature", "--expect-tip", "HEAD~0", "--json"]);
    assert_eq!(wrong_tip.code, 2);
    assert!(!wrong_tip.field("fix").is_empty());

    let missing = fx.run(&["land", "feature", "--expect-tip", &pinned, "--json"]);
    assert_eq!(missing.code, 2, "{}", missing.stderr);
    assert_eq!(missing.field("outcome"), "error");
    assert!(
        missing.field("fix").contains("wheelsdown init"),
        "{}",
        missing.field("fix")
    );

    let config = CHECKED.replace("{root}", &fx.root.to_string_lossy());
    let bootstrap = fx.commit("feature", "wheelsdown.toml", &config);
    let landed = fx.run(&["land", "feature", "--bootstrap", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert!(fx.is_ancestor(&bootstrap, &fx.rev("main")));
}

#[test]
fn a_receipt_is_keyed_by_the_inputs_the_checks_saw() {
    let config = format!("{CHECKED}\n[receipts]\ninputs = [\"{{root}}/dep.txt\"]\n");
    let fx = Fixture::new(Some(&config));
    fx.branch("feature", "f.txt", "f\n");
    let dep = fx.root.join("dep.txt");
    fs::write(&dep, "A\n").unwrap();
    // A dependency refresh during preparation: the first scratch checkout turns A into B.
    let hook = fx.repo.join(".git/hooks/post-checkout");
    let flip = fx.marker("flip");
    fs::write(
        &hook,
        format!(
            "#!/bin/sh\nif [ -f {flip} ]; then rm {flip}; echo B > {dep}; fi\n",
            flip = flip.display(),
            dep = dep.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    fx.touch("flip");

    let first = fx.run(&["land", "feature", "--check", "--json"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    assert_eq!(fs::read_to_string(&dep).unwrap(), "B\n");

    // Back to A: the checks never saw A, so nothing may be reused.
    fs::write(&dep, "A\n").unwrap();
    let again = fx.run(&["land", "feature", "--check", "--json"]);
    assert_eq!(again.code, 0, "{}", again.stderr);
    assert_eq!(again.json["checks_reused"], false);

    // B is what the first run checked: its receipt applies.
    fs::write(&dep, "B\n").unwrap();
    let reused = fx.run(&["land", "feature", "--check", "--json"]);
    assert_eq!(reused.code, 0, "{}", reused.stderr);
    assert_eq!(reused.field("reused_from"), first.field("id"));
}

#[test]
fn a_moved_remote_with_a_new_policy_stops_until_resume() {
    let fx = Fixture::new(Some(CHECKED));
    let other = fx.root.join("other");
    let other_path = other.to_string_lossy().to_string();
    fx.git(
        &fx.root,
        &["clone", "-q", &fx.remote.to_string_lossy(), &other_path],
    );
    // The remote move adds a required check that fails.
    let mut config = fs::read_to_string(other.join("wheelsdown.toml")).unwrap();
    config.push_str("\n[[checks]]\nname = \"new\"\ncommand = \"exit 1\"\n");
    fs::write(other.join("wheelsdown.toml"), config).unwrap();
    fx.git(&other, &["commit", "-qam", "require a new check"]);
    let late = fx.git(&other, &["rev-parse", "HEAD"]);
    fx.script(&format!(
        "echo run >> \"$0.runs\"
         if [ ! -f \"$0.moved\" ]; then touch \"$0.moved\"; git -C {other_path} push -q origin main; fi"
    ));
    fx.branch("feature", "f.txt", "f\n");

    let stopped = fx.run(&["land", "feature", "--json"]);
    assert_eq!(stopped.code, 4, "{}", stopped.stderr);
    assert_eq!(stopped.field("outcome"), "push_pending");
    assert!(
        stopped.field("message").contains("changed wheelsdown.toml"),
        "{}",
        stopped.field("message")
    );
    assert_eq!(
        stopped.field("landed"),
        fx.rev("main"),
        "the local landing stays"
    );
    assert_eq!(fx.remote_main(), late);
    let runs = || fs::read_to_string(fx.root.join("check.sh.runs")).unwrap();
    assert_eq!(runs(), "run\n", "nothing ran on the merge");

    // `resume` is the review: the retry runs under the new policy, whose check fails.
    let resumed = fx.run(&["resume", stopped.field("id"), "--json"]);
    assert_eq!(resumed.code, 4, "{}", resumed.stderr);
    assert_eq!(resumed.json["failure"]["check"], "new");
    assert_eq!(fx.remote_main(), late);
}

#[test]
fn a_candidate_cannot_redirect_a_checkout_link() {
    let config = format!("{CHECKED}\n[checkout]\nlinks = [\"frontend/node_modules\"]\n");
    let fx = Fixture::new(Some(&config));
    fs::create_dir_all(fx.repo.join("frontend/node_modules")).unwrap();
    let outside = fx.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fx.branch("feature", "f.txt", "f\n");
    let worktree = fx.root.join("wt-feature");
    std::os::unix::fs::symlink(&outside, worktree.join("frontend")).unwrap();
    fx.git(&worktree, &["add", "frontend"]);
    fx.git(&worktree, &["commit", "-qm", "frontend is a link"]);

    let result = fx.run(&["land", "feature", "--check", "--json"]);
    assert_eq!(result.code, 2, "{}", result.stderr);
    assert!(
        result.field("message").contains("frontend"),
        "{}",
        result.field("message")
    );
    assert!(fs::symlink_metadata(outside.join("node_modules")).is_err());
}

#[test]
fn scratch_recovery_never_deletes_what_sits_at_its_path() {
    let fx = Fixture::new(Some(CHECKED));
    fx.branch("feature", "f.txt", "f\n");
    assert_eq!(fx.run(&["land", "feature", "--check"]).code, 0);
    // Our scratch is gone from Git; a user's own worktree directory now has its name.
    let scratch = fx.repo.join(".worktrees/wheelsdown");
    let path = scratch.to_string_lossy().to_string();
    fx.git(&fx.repo, &["worktree", "unlock", &path]);
    fx.git(&fx.repo, &["worktree", "remove", "--force", &path]);
    fs::create_dir_all(&scratch).unwrap();
    fs::write(scratch.join("notes.txt"), "mine\n").unwrap();

    let refused = fx.run(&["land", "feature", "--check", "--json"]);
    assert_eq!(refused.code, 2, "{}", refused.stderr);
    assert!(
        refused.field("message").contains("move it away"),
        "{}",
        refused.field("message")
    );
    assert_eq!(
        fs::read_to_string(scratch.join("notes.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn a_target_moved_outside_the_queue_is_named_in_the_output() {
    let fx = Fixture::new(Some(CHECKED));
    let repo = fx.repo.to_string_lossy().to_string();
    // The first check run commits on the local target, as a coordination commit would.
    fx.script(&format!(
        "if [ ! -f \"$0.moved\" ]; then touch \"$0.moved\"; \
         GIT_CONFIG_NOSYSTEM=1 git -C {repo} -c user.name=t -c user.email=t@example.invalid \
         commit -q --allow-empty -m board; fi"
    ));
    let pinned = fx.branch("feature", "f.txt", "f\n");

    let landed = fx.run(&["land", "feature", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(landed.json["attempts"], 2);
    assert!(
        landed.stderr.contains(
            "checks passed, but `main` moved outside the queue; \
             integrating again (attempt 2 of 3)"
        ),
        "{}",
        landed.stderr
    );
    assert!(fx.is_ancestor(&pinned, &fx.rev("main")));

    // The text result says why the checks ran twice.
    let text = fx
        .wheelsdown(&["wait", landed.field("id")])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(
        stdout.contains(
            "note: `main` moved outside the queue once after the checks passed (usually a \
             commit to `main` while a land runs), so wheelsdown integrated again\n"
        ),
        "{stdout}"
    );
}

/// Counts check runs in `check.sh.runs` and commits `file` on `main` in the main worktree
/// the first time it runs (`file` empty: never).
fn counting_check(fx: &Fixture, file: &str) {
    let repo = fx.repo.to_string_lossy();
    fx.script(&format!(
        "echo run >> \"$0.runs\"\n\
         if [ -n \"{file}\" ] && [ ! -f \"$0.moved\" ]; then touch \"$0.moved\"; \
         mkdir -p \"$(dirname {repo}/{file})\"; echo moved >> {repo}/{file}; \
         git -C {repo} add {file}; git -C {repo} -c user.name=t -c user.email=t@example.invalid commit -qm board; fi"
    ));
}

fn runs(fx: &Fixture) -> usize {
    let runs = fs::read_to_string(fx.marker("check.sh.runs")).unwrap_or_default();
    runs.lines().count()
}

fn commit_on_main(fx: &Fixture, file: &str, content: &str) {
    fs::create_dir_all(fx.repo.join(file).parent().unwrap()).unwrap();
    fs::write(fx.repo.join(file), content).unwrap();
    fx.git(&fx.repo, &["add", file]);
    fx.git(&fx.repo, &["commit", "-qm", file]);
}

const IRRELEVANT: &str = "\n[receipts]\nirrelevant_paths = [\"tasks/**\", \"*.toml\"]\n";

#[test]
fn a_move_only_in_irrelevant_paths_keeps_the_passing_result() {
    let fx = Fixture::new(Some(&format!("{CHECKED}{IRRELEVANT}")));
    counting_check(&fx, "tasks/BOARD.md");
    fx.branch("feature", "f.txt", "f\n");

    let landed = fx.run(&["land", "feature", "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(runs(&fx), 1, "the move touched only tasks/");
    assert_eq!(landed.json["attempts"], 2);
    assert_eq!(landed.json["checks_reused"], true);
    let ran_on = landed.json["reused_candidate"].as_str().unwrap();
    assert_ne!(Some(ran_on), landed.json["landed"].as_str());
    assert!(landed.stderr.contains("reusing the checks that passed on"));
    assert_eq!(fx.git(&fx.repo, &["show", "main:tasks/BOARD.md"]), "moved");
}

#[test]
fn a_check_result_carries_across_irrelevant_moves_only() {
    let fx = Fixture::new(Some(&format!("{CHECKED}{IRRELEVANT}")));
    counting_check(&fx, "");
    let land_after = |branch: &str, move_main: &dyn Fn()| {
        fx.branch(branch, &format!("{branch}.txt"), "x\n");
        assert_eq!(fx.run(&["land", branch, "--check", "--json"]).code, 0);
        move_main();
        let landed = fx.run(&["land", branch, "--json"]);
        assert_eq!(landed.code, 0, "{}", landed.stderr);
        landed.json["checks_reused"].as_bool().unwrap()
    };

    assert!(land_after("board", &|| commit_on_main(
        &fx,
        "tasks/BOARD.md",
        "claimed\n"
    )));
    assert_eq!(runs(&fx), 1);
    // A product file, or wheelsdown.toml even though `*.toml` matches it, needs the checks.
    assert!(!land_after("product", &|| commit_on_main(
        &fx,
        "README.md",
        "changed\n"
    )));
    assert_eq!(runs(&fx), 3);
    let config =
        format!("{CHECKED}{IRRELEVANT}# comment\n").replace("{root}", &fx.root.to_string_lossy());
    assert!(!land_after("config", &|| commit_on_main(
        &fx,
        "wheelsdown.toml",
        &config
    )));
    assert_eq!(runs(&fx), 5);
    // So does a submodule moving, even where Git config hides submodule changes.
    fx.git(&fx.repo, &["config", "diff.ignoreSubmodules", "all"]);
    let gitlink = |commit: &str| {
        let entry = format!("160000,{commit},lib");
        fx.git(&fx.repo, &["update-index", "--add", "--cacheinfo", &entry]);
        fx.git(
            &fx.repo,
            &["-c", "diff.ignoreSubmodules=none", "commit", "-qm", "lib"],
        );
    };
    gitlink(&fx.rev("main~1"));
    let other = fx.rev("main");
    assert!(!land_after("submodule", &|| gitlink(&other)));
    assert_eq!(runs(&fx), 7);
}
