//! The submitter's environment, frozen at admission.
//!
//! Non-secret values are stored in the ticket so a later worker can rebuild them. Values that
//! may be secret (`env.pass` and Git network settings) go to a `0600` sidecar that is deleted
//! when the ticket is terminal.

use std::collections::BTreeMap;

/// Passed to checks and to wheelsdown's Git; persisted in the ticket.
const ALLOWLIST: &[&str] = &[
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LC_ALL", "TERM", "TMPDIR",
];
const ALLOWLIST_PREFIX: &str = "XDG_";

/// Identity and config location for wheelsdown's own Git (merge commits); never passed to checks.
const GIT_IDENTITY: &[&str] = &[
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "EMAIL",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
];

/// Needed by network Git; kept only in the sidecar.
pub const NETWORK: &[&str] = &[
    "SSH_AUTH_SOCK",
    "DBUS_SESSION_BUS_ADDRESS",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
];

pub struct Frozen {
    pub env: BTreeMap<String, String>,
    pub git_env: BTreeMap<String, String>,
    pub secret: BTreeMap<String, String>,
}

/// Captures the current process environment for a new ticket.
pub fn freeze(pass: &[String]) -> Frozen {
    let mut frozen = Frozen {
        env: BTreeMap::new(),
        git_env: BTreeMap::new(),
        secret: BTreeMap::new(),
    };
    for (name, value) in std::env::vars() {
        if NETWORK.contains(&name.as_str()) || pass.contains(&name) {
            frozen.secret.insert(name.clone(), value.clone());
        }
        if ALLOWLIST.contains(&name.as_str()) || name.starts_with(ALLOWLIST_PREFIX) {
            frozen.env.insert(name, value);
        } else if GIT_IDENTITY.contains(&name.as_str()) {
            frozen.git_env.insert(name, value);
        }
    }
    frozen
}
