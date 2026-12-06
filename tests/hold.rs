//! Journeys for `--hold`, `confirm` and `cancel`: reservation, notifications, priority,
//! receipt-gated confirm, expiry, cancellation and recovery.

mod support;

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};
use support::{CHECKED, Fixture};

fn runs(fx: &Fixture) -> usize {
    fs::read_to_string(fx.marker("check.sh.runs"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn runs_for(fx: &Fixture, tip: &str) -> usize {
    fs::read_to_string(fx.marker("check.sh.runs"))
        .unwrap_or_default()
        .lines()
        .filter(|line| *line == tip)
        .count()
}

fn commit_on_main(fx: &Fixture, file: &str, content: &str) {
    if let Some(parent) = fx.repo.join(file).parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(fx.repo.join(file), content).unwrap();
    fx.git(&fx.repo, &["add", file]);
    fx.git(&fx.repo, &["commit", "-qm", file]);
}

#[test]
fn hold_confirm_lands_early_and_notifies_blocked_followers() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script("echo \"$WHEELSDOWN_TIP\" >> \"$0.runs\"");
    let before = fx.rev("main");
    let first_sha = fx.branch("first", "a.txt", "a\n");
    let second_sha = fx.branch("second", "b.txt", "b\n");

    let held = fx.run(&["land", "first", "--hold", "--hold-timeout", "60", "--json"]);
    assert_eq!(held.code, 3, "{}", held.stderr);
    let id = held.field("id").to_string();
    assert_eq!(held.field("outcome"), "holding");
    assert_eq!(held.field("state"), "holding");
    assert!(held.json["again"].is_null(), "again must never confirm");
    assert_eq!(held.field("confirm"), format!("wheelsdown confirm {id}"));
    assert_eq!(held.field("cancel"), format!("wheelsdown cancel {id}"));
    assert_eq!(held.json["hold_ttl"], 60);
    let until = held.json["hold_until"].as_u64().unwrap();
    assert_eq!(fx.rev("main"), before, "holding must not move target");
    assert_eq!(runs(&fx), 1);

    // Hold tickets use version 2 so older workers fail closed instead of advancing unconfirmed.
    let ticket_file = fs::read_dir(fx.repo.join(".git/wheelsdown/tickets"))
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with(&format!("-{id}.json"))
        })
        .unwrap()
        .path();
    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(ticket_file).unwrap()).unwrap();
    assert_eq!(stored["version"], 2);

    // Plain land of the same held branch and SHA is refused with the holder id.
    let plain = fx.run(&["land", "first", "--json"]);
    assert_eq!(plain.code, 2);
    assert!(plain.field("error").contains(&id));
    assert!(
        plain
            .field("fix")
            .contains(&format!("wheelsdown confirm {id}"))
    );

    // Re-submitting identical hold intent attaches without renewing the deadline.
    std::thread::sleep(Duration::from_secs(1));
    let attached = fx.run(&["land", "first", "--hold", "--hold-timeout", "60", "--json"]);
    assert_eq!(attached.code, 3);
    assert_eq!(attached.field("id"), id);
    assert_eq!(attached.json["hold_until"].as_u64().unwrap(), until);

    // A follower sees the hold notification on stderr and in JSON (even with --no-wait), and
    // detached `wait --no-wait` prints the stderr hold notice too.
    let follower = fx.run(&["land", "second", "--no-wait", "--json"]);
    assert_eq!(follower.code, 3, "{}", follower.stderr);
    let second_id = follower.field("id").to_string();
    assert!(
        follower
            .stderr
            .contains(&format!("waiting for hold on {id}")),
        "{}",
        follower.stderr
    );
    assert_eq!(follower.json["blocked_by"]["id"], id);
    assert_eq!(follower.json["blocked_by"]["branch"], "first");

    let waited = fx.run(&["wait", &second_id, "--no-wait", "--json"]);
    assert_eq!(waited.code, 3, "{}", waited.stderr);
    assert!(
        waited.stderr.contains(&format!("waiting for hold on {id}")),
        "{}",
        waited.stderr
    );
    assert_eq!(waited.json["blocked_by"]["id"], id);

    let status = fx.run(&["status", "--json"]);
    assert_eq!(status.code, 0);
    assert_eq!(status.json["hold"]["id"], id);
    let queued_second = status.json["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == second_id)
        .unwrap();
    assert_eq!(queued_second["blocked_by"]["id"], id);

    // Confirming lands immediately without waiting out the 60s TTL or rerunning checks, and
    // releases the slot so `second` drains immediately after.
    let start = Instant::now();
    let confirmed = fx.run(&["confirm", &id, "--json"]);
    assert_eq!(confirmed.code, 0, "{}", confirmed.stderr);
    assert_eq!(confirmed.field("outcome"), "landed");
    assert_eq!(confirmed.json["checks_reused"], true);
    assert!(start.elapsed() < Duration::from_secs(15), "must land early");
    assert_eq!(runs_for(&fx, &first_sha), 1, "confirm reused the receipt");

    let second_done = fx.run(&["wait", &second_id, "--json"]);
    assert_eq!(second_done.code, 0, "{}", second_done.stderr);
    assert_eq!(second_done.field("outcome"), "landed");
    assert!(fx.is_ancestor(&first_sha, &fx.rev("main")));
    assert!(fx.is_ancestor(&second_sha, &fx.rev("main")));
    assert!(fx.is_ancestor(confirmed.field("landed"), second_done.field("landed")));
    assert_eq!(runs_for(&fx, &first_sha), 1);
    assert_eq!(runs_for(&fx, &second_sha), 1);

    // Repeated confirm is idempotent.
    let again = fx.run(&["confirm", &id, "--json"]);
    assert_eq!(again.code, 0);
    assert_eq!(again.field("outcome"), "landed");
}

#[test]
fn older_resumed_ticket_cannot_overtake_hold_and_expiry_keeps_receipt() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script("echo run >> \"$0.runs\"");
    let old_sha = fx.branch("old", "old.txt", "old\n");
    let held_sha = fx.branch("held", "held.txt", "held\n");
    let after_sha = fx.branch("after", "after.txt", "after\n");

    // Park an older ticket in `needs_resume`: `gate` lands a new env.pass requirement onto main
    // while `old` is already queued behind it, so `old` parks until `resume`.
    let updated = format!("{CHECKED}\n[env]\npass = [\"EXTRA_VAR\"]\n")
        .replace("{root}", &fx.root.to_string_lossy());
    fx.script(
        "echo run >> \"$0.runs\"\n\
         if [ ! -f \"$0.once\" ]; then touch \"$0.once\"; touch \"$0.gate\"; \
         while [ ! -f \"$0.go\" ]; do sleep 0.05; done; fi",
    );
    fx.branch("gate", "wheelsdown.toml", &updated);
    let gate = fx.spawn(&["land", "gate", "--json"], &[]);
    fx.wait_for("check.sh.gate");

    // Admit `old` while main's wheelsdown.toml does NOT mention EXTRA_VAR.
    let old_admit = fx.run(&["land", "old", "--no-wait", "--json"]);
    assert_eq!(old_admit.code, 3);
    let old_id = old_admit.field("id").to_string();

    fx.touch("check.sh.go");
    let gate_out = support::Outcome::from(gate.wait_with_output().unwrap());
    assert_eq!(gate_out.code, 0, "{}", gate_out.stderr);

    let old_parked = fx.run(&["wait", &old_id, "--json"]);
    assert_eq!(old_parked.code, 3, "{}", old_parked.stderr);
    assert_eq!(old_parked.field("outcome"), "needs_resume");

    // Now `held` (higher seq) passes checks and enters `holding`.
    let held = support::Outcome::from(
        fx.wheelsdown(&["land", "held", "--hold", "--hold-timeout", "30", "--json"])
            .env("EXTRA_VAR", "val1234")
            .output()
            .unwrap(),
    );
    assert_eq!(held.code, 3, "{}", held.stderr);
    let held_id = held.field("id").to_string();
    assert_eq!(held.field("outcome"), "holding");
    let main_during_hold = fx.rev("main");

    // Resume the OLDER ticket `old` (lower seq!) and queue a detached follower `after`.
    let resumed_old = support::Outcome::from(
        fx.wheelsdown(&["resume", &old_id, "--no-wait", "--json"])
            .env("EXTRA_VAR", "val1234")
            .output()
            .unwrap(),
    );
    assert_eq!(resumed_old.code, 3, "{}", resumed_old.stderr);
    let after_admit = support::Outcome::from(
        fx.wheelsdown(&["land", "after", "--no-wait", "--json"])
            .env("EXTRA_VAR", "val1234")
            .output()
            .unwrap(),
    );
    assert_eq!(after_admit.code, 3, "{}", after_admit.stderr);
    let after_id = after_admit.field("id").to_string();

    // Give the worker a moment; neither `old` nor `after` may overtake the active hold.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(fx.rev("main"), main_during_hold);
    assert_eq!(fx.ticket(&old_id)["state"], "queued");
    assert_eq!(fx.ticket(&after_id)["state"], "queued");

    // Confirm `held`: it MUST land before `old` (despite old.seq < held.seq).
    let confirmed = fx.run(&["confirm", &held_id, "--json"]);
    assert_eq!(confirmed.code, 0, "{}", confirmed.stderr);
    assert_eq!(confirmed.field("outcome"), "landed");

    let old_done = fx.run(&["wait", &old_id, "--json"]);
    assert_eq!(old_done.code, 0, "{}", old_done.stderr);
    let after_done = fx.run(&["wait", &after_id, "--json"]);
    assert_eq!(after_done.code, 0, "{}", after_done.stderr);
    assert!(fx.is_ancestor(confirmed.field("landed"), old_done.field("landed")));
    assert!(fx.is_ancestor(old_done.field("landed"), after_done.field("landed")));
    assert!(fx.is_ancestor(&held_sha, &fx.rev("main")));
    assert!(fx.is_ancestor(&old_sha, &fx.rev("main")));
    assert!(fx.is_ancestor(&after_sha, &fx.rev("main")));

    // Expiry path: a 1s hold expires cleanly, never moves main, rejects late confirm, and keeps
    // its passing receipt for a subsequent land.
    let runs_before = runs(&fx);
    fx.branch("exp", "exp.txt", "e\n");
    let exp = support::Outcome::from(
        fx.wheelsdown(&["land", "exp", "--hold", "--hold-timeout", "1", "--json"])
            .env("EXTRA_VAR", "val1234")
            .output()
            .unwrap(),
    );
    assert_eq!(exp.code, 3, "{}", exp.stderr);
    let exp_id = exp.field("id").to_string();
    let main_before_exp = fx.rev("main");

    fx.wait_until("hold expired", || {
        fx.ticket(&exp_id)["outcome"] == "expired"
    });
    assert_eq!(fx.rev("main"), main_before_exp);

    let late_confirm = fx.run(&["confirm", &exp_id, "--json"]);
    assert_eq!(late_confirm.code, 1);
    assert_eq!(late_confirm.field("outcome"), "expired");
    assert_eq!(fx.rev("main"), main_before_exp);

    // Subsequent normal land reuses the kept receipt without rerunning checks.
    let reland = support::Outcome::from(
        fx.wheelsdown(&["land", "exp", "--json"])
            .env("EXTRA_VAR", "val1234")
            .output()
            .unwrap(),
    );
    assert_eq!(reland.code, 0, "{}", reland.stderr);
    assert_eq!(reland.json["checks_reused"], true);
    assert_eq!(runs(&fx), runs_before + 1);
}

#[test]
fn cancel_releases_slot_even_without_sidecar_and_keeps_receipt() {
    let config = format!("{CHECKED}\n[env]\npass = [\"HOLD_SECRET\"]\n");
    let fx = Fixture::new(Some(&config));
    fx.script("echo run >> \"$0.runs\"");
    fx.branch("first", "a.txt", "a\n");
    let second_sha = fx.branch("second", "b.txt", "b\n");

    let held = support::Outcome::from(
        fx.wheelsdown(&["land", "first", "--hold", "--hold-timeout", "60", "--json"])
            .env("HOLD_SECRET", "s3cr3t-value")
            .output()
            .unwrap(),
    );
    assert_eq!(held.code, 3, "{}", held.stderr);
    let id = held.field("id").to_string();
    assert_eq!(held.field("outcome"), "holding");

    // Delete the sidecar before cancelling: cancel must still finalize without parking.
    let sidecar = fx.repo.join(format!(".git/wheelsdown/tickets/{id}.env"));
    assert!(sidecar.exists());
    fs::remove_file(&sidecar).unwrap();

    // Cancel releases the slot cleanly and keeps the receipt & user branch.
    let cancelled = fx.run(&["cancel", &id, "--json"]);
    assert_eq!(cancelled.code, 1, "{}", cancelled.stderr);
    assert_eq!(cancelled.field("outcome"), "cancelled");
    assert!(fx.root.join("wt-first").exists());
    assert_eq!(
        fx.run(&["cancel", &id, "--json"]).field("outcome"),
        "cancelled"
    );

    // Re-landing `first` reuses the passing receipt that cancel preserved.
    let reland = support::Outcome::from(
        fx.wheelsdown(&["land", "first", "--json"])
            .env("HOLD_SECRET", "s3cr3t-value")
            .output()
            .unwrap(),
    );
    assert_eq!(reland.code, 0, "{}", reland.stderr);
    assert_eq!(reland.json["checks_reused"], true);
    assert_eq!(runs(&fx), 1);

    // Cancel refuses a non-holding ticket.
    let bad = fx.run(&["cancel", reland.field("id"), "--json"]);
    assert_eq!(bad.code, 2);

    // Cancel while a follower is live-observing immediately unblocks the follower.
    let held2 = support::Outcome::from(
        fx.wheelsdown(&["land", "second", "--hold", "--hold-timeout", "60", "--json"])
            .env("HOLD_SECRET", "s3cr3t-value")
            .output()
            .unwrap(),
    );
    assert_eq!(held2.code, 3);
    let id2 = held2.field("id").to_string();
    fx.branch("third", "c.txt", "c\n");
    let third = fx.spawn(
        &["land", "third", "--json"],
        &[("HOLD_SECRET", "s3cr3t-value")],
    );
    fx.wait_until("third queued", || {
        fx.run(&["status", "--json"]).json["queue"]
            .as_array()
            .unwrap()
            .len()
            >= 2
    });
    assert_eq!(fx.run(&["cancel", &id2, "--json"]).code, 1);
    let third_out = support::Outcome::from(third.wait_with_output().unwrap());
    assert_eq!(third_out.code, 0, "{}", third_out.stderr);
    assert!(
        third_out
            .stderr
            .contains(&format!("waiting for hold on {id2}")),
        "{}",
        third_out.stderr
    );
    assert!(!fx.is_ancestor(&second_sha, &fx.rev("main")));
}

#[test]
fn confirm_refuses_on_relevant_drift_carries_irrelevant_and_rejects_flaky_hold() {
    let config = format!("{CHECKED}\n[receipts]\nirrelevant_paths = [\"tasks/**\"]\n");
    let fx = Fixture::new(Some(&config));
    fx.script("echo run >> \"$0.runs\"");

    // 1. Relevant move on main during hold -> confirm refuses WITHOUT rerunning checks.
    fx.branch("drifted", "d.txt", "d\n");
    let held = fx.run(&[
        "land",
        "drifted",
        "--hold",
        "--hold-timeout",
        "60",
        "--json",
    ]);
    assert_eq!(held.code, 3, "{}", held.stderr);
    let id = held.field("id").to_string();
    assert_eq!(runs(&fx), 1);

    commit_on_main(&fx, "README.md", "changed outside queue\n");
    let refused = fx.run(&["confirm", &id, "--json"]);
    assert_eq!(refused.code, 1, "{}", refused.stderr);
    assert_eq!(refused.field("outcome"), "refused");
    assert_eq!(runs(&fx), 1, "confirm must not start a fresh check run");
    assert!(refused.field("fix").contains("restart any stopped service"));

    // 2. Irrelevant move on main during hold -> confirm carries receipt and lands fast.
    fx.branch("board_ok", "e.txt", "e\n");
    let held2 = fx.run(&[
        "land",
        "board_ok",
        "--hold",
        "--hold-timeout",
        "60",
        "--json",
    ]);
    assert_eq!(held2.code, 3, "{}", held2.stderr);
    let id2 = held2.field("id").to_string();
    assert_eq!(runs(&fx), 2);

    commit_on_main(&fx, "tasks/BOARD.md", "updated during hold\n");
    let landed = fx.run(&["confirm", &id2, "--json"]);
    assert_eq!(landed.code, 0, "{}", landed.stderr);
    assert_eq!(landed.field("outcome"), "landed");
    assert_eq!(landed.json["checks_reused"], true);
    assert_eq!(runs(&fx), 2, "carried receipt avoided rerun");

    // 3. Flaky check cannot enter hold (no reusable receipt).
    let flaky_cfg = r#"target = "main"
remote = "origin"

[[checks]]
name = "flaky"
command = "sh {root}/check.sh"
retries = 1
"#;
    let fx_flaky = Fixture::new(Some(flaky_cfg));
    fx_flaky.script("if [ ! -f \"$0.first\" ]; then touch \"$0.first\"; exit 1; fi\nexit 0");
    fx_flaky.branch("flaky_br", "f.txt", "f\n");
    let out = fx_flaky.run(&["land", "flaky_br", "--hold", "--json"]);
    assert_eq!(out.code, 1, "{}", out.stderr);
    assert_eq!(out.field("outcome"), "refused");
    assert!(out.field("message").contains("flaky"));
}

#[test]
fn hold_recovers_after_worker_kill() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script("echo run >> \"$0.runs\"");
    let sha = fx.branch("recover", "r.txt", "r\n");

    let held = fx.run(&[
        "land",
        "recover",
        "--hold",
        "--hold-timeout",
        "30",
        "--json",
    ]);
    assert_eq!(held.code, 3, "{}", held.stderr);
    let id = held.field("id").to_string();
    let pid = held.json["worker_pid"].as_u64().unwrap().to_string();

    // Kill the holding worker; confirm kicks a fresh worker and still lands cleanly.
    Command::new("kill").args(["-KILL", &pid]).status().unwrap();
    fx.wait_until("killed worker gone", || fx.lock_holders() == 0);

    let confirmed = fx.run(&["confirm", &id, "--json"]);
    assert_eq!(confirmed.code, 0, "{}", confirmed.stderr);
    assert_eq!(confirmed.field("outcome"), "landed");
    assert!(fx.is_ancestor(&sha, &fx.rev("main")));
    assert_eq!(runs(&fx), 1);
}

#[test]
fn confirm_defers_moved_remote_push_retry_to_resume() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script("echo run >> \"$0.runs\"");
    let sha = fx.branch("held", "h.txt", "h\n");

    let held = fx.run(&["land", "held", "--hold", "--hold-timeout", "60", "--json"]);
    assert_eq!(held.code, 3, "{}", held.stderr);
    let id = held.field("id").to_string();
    assert_eq!(runs(&fx), 1);

    // Prepare a competing commit in another clone, pushed synchronously by a pre-push hook right
    // as `confirm` attempts to push (after local advance, before remote update).
    let other = fx.root.join("other-clone");
    fx.git(
        &fx.root,
        &[
            "clone",
            "-q",
            fx.remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    fs::write(other.join("remote.txt"), "moved\n").unwrap();
    fx.git(&other, &["add", "remote.txt"]);
    fx.git(&other, &["commit", "-qm", "remote move"]);

    let hook = fx.repo.join(".git/hooks/pre-push");
    let moved_marker = fx.marker("remote-moved");
    let hook_body = format!(
        "#!/bin/sh\nif [ ! -f \"{}\" ]; then\n  touch \"{}\"\n  git -C \"{}\" push -q origin main\nfi\nexit 0\n",
        moved_marker.display(),
        moved_marker.display(),
        other.display()
    );
    fs::write(&hook, hook_body).unwrap();
    Command::new("chmod").arg("+x").arg(&hook).status().unwrap();

    let confirmed = fx.run(&["confirm", &id, "--json"]);
    assert_eq!(confirmed.code, 4, "{}", confirmed.stderr);
    assert_eq!(confirmed.field("outcome"), "push_pending");
    assert_eq!(runs(&fx), 1, "confirm must not run push-retry checks");
    assert!(
        fx.is_ancestor(&sha, &fx.rev("main")),
        "local landing stays intact"
    );

    // Explicit `resume` is authorized to merge the remote tip and run fresh checks.
    let resumed = fx.run(&["resume", &id, "--json"]);
    assert_eq!(resumed.code, 0, "{}", resumed.stderr);
    assert_eq!(resumed.field("outcome"), "landed");
    assert_eq!(runs(&fx), 2);
    assert!(fx.is_ancestor(&sha, &fx.remote_main()));
}

#[test]
fn hold_that_parks_before_first_check_still_reserves_queue_after_resume() {
    let fx = Fixture::new(Some(CHECKED));
    let updated = format!("{CHECKED}\n[env]\npass = [\"LATE_VAR\"]\n")
        .replace("{root}", &fx.root.to_string_lossy());
    fx.script(
        "echo \"$WHEELSDOWN_TIP\" >> \"$0.runs\"\n\
         if [ ! -f \"$0.once\" ]; then touch \"$0.once\"; touch \"$0.gate\"; \
         while [ ! -f \"$0.go\" ]; do sleep 0.05; done; fi",
    );
    let held_sha = fx.branch("held", "h.txt", "h\n");
    let follower_sha = fx.branch("follower", "f.txt", "f\n");
    fx.branch("gate", "wheelsdown.toml", &updated);

    let gate = fx.spawn(&["land", "gate", "--json"], &[]);
    fx.wait_for("check.sh.gate");

    // Queue a `--hold` before `gate` adds `LATE_VAR` to main, so it parks before its first check.
    let admitted = fx.run(&[
        "land",
        "held",
        "--hold",
        "--hold-timeout",
        "30",
        "--no-wait",
        "--json",
    ]);
    assert_eq!(admitted.code, 3, "{}", admitted.stderr);
    let held_id = admitted.field("id").to_string();

    fx.touch("check.sh.go");
    assert_eq!(
        support::Outcome::from(gate.wait_with_output().unwrap()).code,
        0
    );

    let parked = fx.run(&["wait", &held_id, "--json"]);
    assert_eq!(parked.code, 3, "{}", parked.stderr);
    assert_eq!(parked.field("outcome"), "needs_resume");

    // Resume supplies `LATE_VAR`; the ticket runs checks and enters `holding` with its reservation
    // intact (blocking followers and supporting confirm).
    let resumed_hold = support::Outcome::from(
        fx.wheelsdown(&["resume", &held_id, "--json"])
            .env("LATE_VAR", "val1234")
            .output()
            .unwrap(),
    );
    assert_eq!(resumed_hold.code, 3, "{}", resumed_hold.stderr);
    assert_eq!(resumed_hold.field("outcome"), "holding");
    let main_during_hold = fx.rev("main");

    let follower = support::Outcome::from(
        fx.wheelsdown(&["land", "follower", "--no-wait", "--json"])
            .env("LATE_VAR", "val1234")
            .output()
            .unwrap(),
    );
    assert_eq!(follower.code, 3, "{}", follower.stderr);
    let follower_id = follower.field("id").to_string();
    assert_eq!(follower.json["blocked_by"]["id"], held_id);

    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(fx.rev("main"), main_during_hold);
    assert_eq!(fx.ticket(&follower_id)["state"], "queued");

    let confirmed = fx.run(&["confirm", &held_id, "--json"]);
    assert_eq!(confirmed.code, 0, "{}", confirmed.stderr);
    let follower_done = fx.run(&["wait", &follower_id, "--json"]);
    assert_eq!(follower_done.code, 0, "{}", follower_done.stderr);
    assert!(fx.is_ancestor(confirmed.field("landed"), follower_done.field("landed")));
    assert!(fx.is_ancestor(&held_sha, &fx.rev("main")));
    assert!(fx.is_ancestor(&follower_sha, &fx.rev("main")));
    assert_eq!(runs_for(&fx, &held_sha), 1);
}

#[test]
fn parked_confirmed_hold_cannot_overtake_newer_active_hold_after_worker_death() {
    let config = format!("{CHECKED}\n[env]\npass = [\"HOLD_SECRET\"]\n");
    let fx = Fixture::new(Some(&config));
    fx.script("echo run >> \"$0.runs\"");
    let a_sha = fx.branch("a", "a.txt", "a\n");
    let b_sha = fx.branch("b", "b.txt", "b\n");

    // Ticket A enters hold, loses its sidecar, and parks in `needs_resume` on `confirm`.
    let held_a = support::Outcome::from(
        fx.wheelsdown(&["land", "a", "--hold", "--hold-timeout", "60", "--json"])
            .env("HOLD_SECRET", "s3cr3t-value")
            .output()
            .unwrap(),
    );
    assert_eq!(held_a.code, 3, "{}", held_a.stderr);
    let a_id = held_a.field("id").to_string();
    fs::remove_file(fx.repo.join(format!(".git/wheelsdown/tickets/{a_id}.env"))).unwrap();

    let parked_a = fx.run(&["confirm", &a_id, "--json"]);
    assert_eq!(parked_a.code, 3, "{}", parked_a.stderr);
    assert_eq!(parked_a.field("outcome"), "needs_resume");

    // Ticket B enters hold; then B's worker dies.
    let held_b = support::Outcome::from(
        fx.wheelsdown(&["land", "b", "--hold", "--hold-timeout", "60", "--json"])
            .env("HOLD_SECRET", "s3cr3t-value")
            .output()
            .unwrap(),
    );
    assert_eq!(held_b.code, 3, "{}", held_b.stderr);
    let b_id = held_b.field("id").to_string();
    let b_pid = held_b.json["worker_pid"].as_u64().unwrap().to_string();
    let main_during_b = fx.rev("main");

    Command::new("kill")
        .args(["-KILL", &b_pid])
        .status()
        .unwrap();
    fx.wait_until("B worker dead", || fx.lock_holders() == 0);

    // Resuming older confirmed ticket A kicks a fresh worker; A must NOT overtake B's hold.
    let resumed_a = support::Outcome::from(
        fx.wheelsdown(&["resume", &a_id, "--no-wait", "--json"])
            .env("HOLD_SECRET", "s3cr3t-value")
            .output()
            .unwrap(),
    );
    assert_eq!(resumed_a.code, 3, "{}", resumed_a.stderr);
    assert!(
        resumed_a
            .stderr
            .contains(&format!("waiting for hold on {b_id}")),
        "{}",
        resumed_a.stderr
    );
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        fx.rev("main"),
        main_during_b,
        "A must not move target during B hold"
    );
    assert_eq!(fx.ticket(&a_id)["state"], "queued");

    // Confirming B lands B first, then A drains cleanly after B.
    let landed_b = fx.run(&["confirm", &b_id, "--json"]);
    assert_eq!(landed_b.code, 0, "{}", landed_b.stderr);
    let landed_a = fx.run(&["wait", &a_id, "--json"]);
    assert_eq!(landed_a.code, 0, "{}", landed_a.stderr);
    assert!(fx.is_ancestor(landed_b.field("landed"), landed_a.field("landed")));
    assert!(fx.is_ancestor(&b_sha, &fx.rev("main")));
    assert!(fx.is_ancestor(&a_sha, &fx.rev("main")));
}

#[test]
fn plain_land_refuses_active_hold_even_if_queued_earlier_on_same_sha() {
    let fx = Fixture::new(Some(CHECKED));
    fx.script(
        "if [ ! -f \"$0.once\" ]; then touch \"$0.once\"; touch \"$0.started\"; \
         while [ ! -f \"$0.go\" ]; do sleep 0.05; done; fi",
    );
    fx.branch("same", "s.txt", "s\n");

    let hold_child = fx.spawn(
        &["land", "same", "--hold", "--hold-timeout", "60", "--json"],
        &[],
    );
    fx.wait_for("check.sh.started");

    // Queue a plain land for the same branch & SHA while the hold is still checking.
    let early_plain = fx.run(&["land", "same", "--no-wait", "--json"]);
    assert_eq!(early_plain.code, 3, "{}", early_plain.stderr);

    fx.touch("check.sh.go");
    let held = support::Outcome::from(hold_child.wait_with_output().unwrap());
    assert_eq!(held.code, 3, "{}", held.stderr);
    let hold_id = held.field("id").to_string();
    assert_eq!(held.field("outcome"), "holding");

    // A second plain land now MUST refuse naming the active holder (not attach to early_plain).
    let second_plain = fx.run(&["land", "same", "--json"]);
    assert_eq!(second_plain.code, 2, "{}", second_plain.stderr);
    assert!(second_plain.field("error").contains(&hold_id));
    assert!(
        second_plain
            .field("fix")
            .contains(&format!("wheelsdown confirm {hold_id}"))
    );

    assert_eq!(fx.run(&["cancel", &hold_id, "--json"]).code, 1);
    assert_eq!(fx.run(&["wait", early_plain.field("id"), "--json"]).code, 0);
}
