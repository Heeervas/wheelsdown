//! The ticket: one authoritative record per submission, from admission to result.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const TICKET_VERSION: u32 = 1;
/// Tickets submitted with `--hold` use version 2 so older workers fail closed instead of
/// advancing the target without confirmation.
pub const HOLD_TICKET_VERSION: u32 = 2;
/// Tickets that push to a branch other than the target (`--push-branch`) use version 3 so
/// older workers fail closed instead of pushing the target.
pub const PUSH_BRANCH_TICKET_VERSION: u32 = 3;
pub const DEFAULT_HOLD_SECS: u64 = 180;
pub const MAX_HOLD_SECS: u64 = 600;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Land,
    Check,
}

/// Who may act on the ticket next.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for a worker.
    Queued,
    /// Claimed by the worker that holds the run lock.
    Running,
    /// Checks passed; holding the head of the queue until `confirm`, `cancel` or timeout.
    Holding,
    /// Parked; only `wheelsdown resume <id>` continues it. The queue moves on.
    NeedsResume,
    /// Terminal: `outcome` is set.
    Done,
}

/// The last step the worker journaled.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Integrating,
    Checking,
    Checked,
    Advancing,
    LandedLocal,
    Pushing,
    Pushed,
    Verified,
    Cleaned,
    Done,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Queued => "queued",
            Phase::Integrating => "integrating",
            Phase::Checking => "checking",
            Phase::Checked => "checked",
            Phase::Advancing => "advancing",
            Phase::LandedLocal => "landed locally",
            Phase::Pushing => "pushing",
            Phase::Pushed => "pushed",
            Phase::Verified => "verified",
            Phase::Cleaned => "cleaned",
            Phase::Done => "done",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HoldDecision {
    Confirmed,
    Cancelled,
    Expired,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Landed,
    Checked,
    Refused,
    Cancelled,
    Expired,
    Error,
    PushPending,
    PushUnconfirmed,
}

impl Outcome {
    pub fn exit_code(self) -> i32 {
        match self {
            Outcome::Landed | Outcome::Checked => 0,
            Outcome::Refused | Outcome::Cancelled | Outcome::Expired => 1,
            Outcome::Error => 2,
            Outcome::PushPending | Outcome::PushUnconfirmed => 4,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Failure {
    pub check: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub last_lines: Vec<String>,
    pub log: String,
    pub repro: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Resource {
    /// `removed`, `kept` or `absent`.
    pub status: String,
    pub reason: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct CleanupReport {
    pub worktree: Resource,
    pub branch: Resource,
    pub remote_branch: Resource,
}

impl CleanupReport {
    pub fn all_kept(reason: &str) -> Self {
        let kept = || Resource {
            status: "kept".to_string(),
            reason: reason.to_string(),
        };
        Self {
            worktree: kept(),
            branch: kept(),
            remote_branch: kept(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Ticket {
    pub version: u32,
    pub id: String,
    pub seq: u64,
    pub created_at: u64,
    pub updated_at: u64,

    // Intent, frozen at admission.
    pub branch: String,
    pub pinned: String,
    pub target: String,
    pub mode: Mode,
    pub keep: bool,
    pub note: Option<String>,
    pub remote: Option<String>,
    pub bootstrap: bool,
    pub network_timeout: u64,
    /// `env.pass` names examined at admission; their values live in the sidecar.
    pub pass_names: Vec<String>,
    /// Allowlisted, non-secret environment for checks and Git.
    pub env: BTreeMap<String, String>,
    /// Non-secret Git identity and config-location variables for wheelsdown's own Git.
    pub git_env: BTreeMap<String, String>,
    /// Names whose values were frozen in the `0600` sidecar.
    pub sidecar: Vec<String>,

    // Progress.
    pub state: State,
    pub phase: Phase,
    pub worker_pid: Option<u32>,
    pub attempts: u32,
    pub rechecked: bool,
    pub push_retried: bool,
    pub flaky: bool,

    // Frozen integration values.
    pub comparison_base: Option<String>,
    pub expected_local: Option<String>,
    pub integration_base: Option<String>,
    pub remote_base: Option<String>,
    pub candidate: Option<String>,
    pub landed: Option<String>,

    // Result.
    pub outcome: Option<Outcome>,
    pub message: Option<String>,
    pub failure: Option<Failure>,
    pub fix: Option<String>,
    pub checks_reused_from: Option<String>,
    pub cleanup: Option<CleanupReport>,
    /// Receipt key of the inputs the checks last saw (or of the receipt reused).
    #[serde(default)]
    pub receipt_key: Option<String>,
    /// `receipt_key` without the bases (see `Receipt::family`).
    #[serde(default)]
    pub receipt_family: Option<String>,
    /// The commit the reused checks ran on, when it is not the candidate: the target moved
    /// since, only in `[receipts] irrelevant_paths`.
    #[serde(default)]
    pub reused_candidate: Option<String>,
    /// Exact resources cleanup decided to remove, journaled before removing any of them.
    #[serde(default)]
    pub cleanup_plan: Option<CleanupPlan>,
    /// `env.pass` names the target's config started to need after admission; `resume`
    /// captures them from the caller and refuses without them.
    #[serde(default)]
    pub added_pass_names: Vec<String>,
    /// The moved remote tip whose changed wheelsdown.toml stopped the push retry. An explicit
    /// `resume` is the review: a retry onto this same tip then runs under its config.
    #[serde(default)]
    pub policy_review: Option<String>,
    /// Requested hold duration in seconds (`--hold`). `None` for ordinary submissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_ttl: Option<u64>,
    /// Epoch timestamp (seconds, rounded up) when an active hold expires (set upon entering
    /// `State::Holding`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_until: Option<u64>,
    /// Subsecond epoch deadline in milliseconds for hold expiry checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_until_ms: Option<u64>,
    /// The single atomic winner of `confirm`, `cancel` or expiry for a `--hold` ticket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_decision: Option<HoldDecision>,
    /// Set when a confirmed hold parks (or is resumed), relinquishing queue priority so it
    /// cannot overtake a newer active hold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_relinquished: bool,
    /// Set by an explicit `wheelsdown resume <id>` on a confirmed hold, authorizing fresh
    /// push-retry checks after any stopped service has been restarted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_resumed: bool,
    /// True when the caller explicitly chose the target branch with `--target`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub target_override: bool,
    /// Optional GitHub CLI account (`user` or `user@hostname`) switched via `gh auth switch`
    /// before network Git commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gh_user: Option<String>,
    /// Remote branch that receives the landed commit (`--push-branch`) when it is not the
    /// target. `None` delivers to the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_branch: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct CleanupPlan {
    pub worktree: Option<String>,
    pub worktree_head: Option<String>,
    /// The worktree's administrative directory (`.git` file target).
    #[serde(default)]
    pub worktree_gitdir: Option<String>,
    pub branch: Option<String>,
    pub remote_branch: Option<String>,
}

impl Ticket {
    /// Every `env.pass` name the ticket's checks may need.
    pub fn all_pass_names(&self) -> Vec<String> {
        let mut names = self.pass_names.clone();
        for name in &self.added_pass_names {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }

    /// The remote branch delivery pushes to and proves: `--push-branch`, else the target.
    pub fn delivery_branch(&self) -> &str {
        self.push_branch.as_deref().unwrap_or(&self.target)
    }

    /// Same intent means a resubmission attaches instead of queueing a duplicate.
    pub fn same_intent(&self, other: &Ticket) -> bool {
        self.branch == other.branch
            && self.pinned == other.pinned
            && self.target == other.target
            && self.target_override == other.target_override
            && self.gh_user == other.gh_user
            && self.delivery_branch() == other.delivery_branch()
            && self.mode == other.mode
            && self.keep == other.keep
            && self.note == other.note
            && self.remote == other.remote
            && self.bootstrap == other.bootstrap
            && self.hold_ttl == other.hold_ttl
    }

    pub fn is_terminal(&self) -> bool {
        self.state == State::Done
    }

    /// Queued, or claimed by a worker that may have died; the run-lock holder decides which.
    pub fn is_runnable(&self) -> bool {
        matches!(self.state, State::Queued | State::Running)
    }

    /// Active hold reservation: stays ahead of ordinary queued or resumed tickets until the
    /// hold settles (cancelled, expired, relinquished by parking, or landed locally).
    pub fn has_reservation(&self) -> bool {
        !self.hold_relinquished
            && matches!(self.state, State::Holding | State::Queued | State::Running)
            && (self.state == State::Holding
                || (self.hold_decision.is_some() && self.phase < Phase::LandedLocal))
    }

    pub fn hold_deadline_ms(&self) -> u64 {
        self.hold_until_ms
            .unwrap_or_else(|| self.hold_until.unwrap_or(0).saturating_mul(1000))
    }

    pub fn hold_remaining_secs(&self, now_ms: u64) -> Option<u64> {
        if self.state == State::Holding && self.hold_decision.is_none() {
            Some(
                self.hold_deadline_ms()
                    .saturating_sub(now_ms)
                    .div_ceil(1000),
            )
        } else {
            None
        }
    }

    pub fn is_hold_expired(&self, now_ms: u64) -> bool {
        self.state == State::Holding
            && self.hold_decision.is_none()
            && now_ms >= self.hold_deadline_ms()
    }

    pub fn file_name(&self) -> String {
        format!("{:06}-{}.json", self.seq, self.id)
    }
}
