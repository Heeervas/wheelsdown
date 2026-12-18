//! Journeys for `land --push-branch`: land on the local target, deliver to another branch.

mod support;

use std::fs;
use support::{CHECKED, Fixture};

#[test]
fn push_branch_delivers_aside_and_a_plain_land_catches_the_target_up() {
    let fx = Fixture::new(Some(CHECKED));
    let initial = fx.remote_main();
    let remote_wip = || fx.git(&fx.remote, &["rev-parse", "wip"]);
    let first_tip = fx.branch("first", "a.txt", "a\n");
    let second_tip = fx.branch("second", "b.txt", "b\n");

    let first = fx.run(&["land", "first", "--push-branch", "wip", "--keep", "--json"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    assert_eq!(first.field("push_branch"), "wip");
    assert_eq!(
        first.field("landed"),
        fx.rev("main"),
        "local target advanced"
    );
    assert_eq!(remote_wip(), fx.rev("main"));
    assert_eq!(fx.remote_main(), initial, "the remote target is untouched");

    // Held (version 3 ticket with a hold), then confirmed: the Nadi landing path.
    let held = fx.run(&[
        "land",
        "second",
        "--hold",
        "--push-branch",
        "wip",
        "--keep",
        "--json",
    ]);
    assert_eq!(held.code, 3, "{}", held.stderr);
    let second = fx.run(&["confirm", held.field("id"), "--json"]);
    assert_eq!(second.code, 0, "{}", second.stderr);
    assert_eq!(remote_wip(), second.field("landed"));
    assert_eq!(fx.remote_main(), initial);

    // The first landing's proof reads `wip`, which moved past it, not the remote target.
    let cleaned = fx.run(&["cleanup", first.field("id"), "--json"]);
    assert_eq!(cleaned.code, 0, "{}", cleaned.stderr);
    assert_eq!(
        cleaned.json["cleanup"]["branch"]["status"], "removed",
        "{}",
        cleaned.json["cleanup"]
    );

    let third_tip = fx.branch("third", "c.txt", "c\n");
    let plain = fx.run(&["land", "third", "--json"]);
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    let main = fx.remote_main();
    assert_eq!(main, fx.rev("main"));
    for tip in [&first_tip, &second_tip, &third_tip] {
        assert!(fx.is_ancestor(tip, &main), "origin/main has {tip}");
    }
}

#[test]
fn a_diverged_push_branch_stops_pending_without_a_merge_retry() {
    let fx = Fixture::new(Some(CHECKED));
    let other = fx.root.join("other");
    let other_path = other.to_string_lossy().to_string();
    fx.git(
        &fx.root,
        &["clone", "-q", &fx.remote.to_string_lossy(), &other_path],
    );
    fx.git(&other, &["checkout", "-qb", "wip"]);
    fs::write(other.join("elsewhere.txt"), "x\n").unwrap();
    fx.git(&other, &["add", "elsewhere.txt"]);
    fx.git(&other, &["commit", "-qm", "elsewhere"]);
    fx.git(&other, &["push", "-q", "origin", "wip"]);
    let diverged = fx.git(&other, &["rev-parse", "HEAD"]);
    fx.branch("feature", "f.txt", "f\n");

    let result = fx.run(&["land", "feature", "--push-branch", "wip", "--json"]);
    assert_eq!(result.code, 4, "{}", result.stderr);
    assert_eq!(result.field("outcome"), "push_pending");
    assert_eq!(result.field("landed"), fx.rev("main"));
    assert!(
        !fx.is_ancestor(&diverged, &fx.rev("main")),
        "no merge retry"
    );
    assert_eq!(fx.git(&fx.remote, &["rev-parse", "wip"]), diverged);
    assert!(
        result.field("fix").contains("refs/heads/wip"),
        "{}",
        result.json
    );
}
