//! `wheelsdown.toml`, always read from a commit, never from a working tree.

use crate::git::Git;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

pub const FILE: &str = "wheelsdown.toml";

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_target")]
    pub target: String,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub checks: Vec<Check>,
    #[serde(default)]
    pub receipts: Receipts,
    #[serde(default)]
    pub checkout: Checkout,
    #[serde(default)]
    pub git: GitSettings,
    #[serde(default)]
    pub env: EnvSettings,
    #[serde(default)]
    pub cleanup: CleanupSettings,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub name: String,
    pub command: String,
    #[serde(default = "default_check_timeout")]
    pub timeout: u64,
    #[serde(default)]
    pub retries: u8,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Receipts {
    #[serde(default)]
    pub inputs: Vec<String>,
    /// Git glob pathspecs, from the repository root, that no check reads. A passing result
    /// also holds for an integration whose base and candidate differ from the checked ones
    /// only there. Left out of the serialized config when empty, so receipt keys of configs
    /// without it do not change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub irrelevant_paths: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Checkout {
    #[serde(default)]
    pub links: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct GitSettings {
    #[serde(default = "default_network_timeout")]
    pub network_timeout: u64,
    /// Optional GitHub CLI account to activate (`gh auth switch --user <user>`) before
    /// network Git commands. Accepts `user` or `user@hostname`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gh_user: Option<String>,
}

impl Default for GitSettings {
    fn default() -> Self {
        Self {
            network_timeout: default_network_timeout(),
            gh_user: None,
        }
    }
}

pub fn validate_gh_user(spec: &str) -> Result<()> {
    if spec.is_empty()
        || spec.chars().any(|ch| ch.is_whitespace() || ch == '\0')
        || spec.starts_with('-')
    {
        bail!(
            "invalid gh_user `{spec}`: must be `user` or `user@hostname` without whitespace or leading `-`"
        );
    }
    if let Some((user, host)) = spec.split_once('@')
        && (user.is_empty() || host.is_empty() || host.contains('@') || host.starts_with('-'))
    {
        bail!("invalid gh_user `{spec}`: expected `user` or `user@hostname` with non-empty parts");
    }
    Ok(())
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EnvSettings {
    #[serde(default)]
    pub pass: Vec<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CleanupSettings {
    #[serde(default)]
    pub allow_ignored: Vec<String>,
}

fn default_target() -> String {
    "main".to_string()
}

fn default_check_timeout() -> u64 {
    1800
}

fn default_network_timeout() -> u64 {
    300
}

impl Default for Config {
    fn default() -> Self {
        toml::from_str("").expect("empty config parses")
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Config> {
        let config: Config = toml::from_str(text).context("invalid wheelsdown.toml")?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.target.trim().is_empty() {
            bail!("wheelsdown.toml: `target` is empty");
        }
        if let Some(user) = &self.git.gh_user {
            validate_gh_user(user).context("wheelsdown.toml: [git] gh_user")?;
        }
        let mut names = Vec::new();
        for check in &self.checks {
            if check.name.trim().is_empty() || check.command.trim().is_empty() {
                bail!("wheelsdown.toml: every check needs a `name` and a `command`");
            }
            if check.retries > 1 {
                bail!("wheelsdown.toml: check `{}` has retries > 1", check.name);
            }
            if check.timeout == 0 {
                bail!("wheelsdown.toml: check `{}` has timeout 0", check.name);
            }
            if names.contains(&check.name) {
                bail!("wheelsdown.toml: check name `{}` is repeated", check.name);
            }
            names.push(check.name.clone());
        }
        for link in &self.checkout.links {
            let plain = Path::new(link)
                .components()
                .all(|component| matches!(component, Component::Normal(_)));
            if link.is_empty() || !plain {
                bail!(
                    "wheelsdown.toml: checkout.links `{link}` must be a relative path inside the \
                     worktree, without `..`"
                );
            }
        }
        for pattern in &self.receipts.irrelevant_paths {
            let climbs = pattern.split('/').any(|part| part == "..");
            let magic = pattern.starts_with(':') || pattern.starts_with('/');
            if pattern.trim().is_empty() || climbs || magic || pattern.contains('\0') {
                bail!(
                    "wheelsdown.toml: receipts.irrelevant_paths `{pattern}` must be a glob \
                     relative to the repository root, without `..` or a leading `/` or `:`"
                );
            }
        }
        Ok(())
    }

    /// Reads and validates the config committed in `commit`, or `None` when it has none.
    pub fn at_commit(git: &Git, cwd: &Path, commit: &str) -> Result<Option<Config>> {
        let spec = format!("{commit}:{FILE}");
        if !git.raw(cwd, &["cat-file", "-e", &spec])?.success() {
            return Ok(None);
        }
        let text = git.run(cwd, &["cat-file", "blob", &spec])?;
        Config::parse(&text)
            .with_context(|| format!("in {FILE} at {}", short(commit)))
            .map(Some)
    }
}

pub fn short(oid: &str) -> &str {
    oid.get(..12).unwrap_or(oid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_stay_inside_the_worktree() {
        let parse = |link: &str| Config::parse(&format!("[checkout]\nlinks = [\"{link}\"]\n"));
        assert!(parse("node_modules").is_ok());
        assert!(parse("frontend/node_modules").is_ok());
        for bad in ["/etc", "../shared", "a/../../b", "./x", ""] {
            assert!(parse(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn irrelevant_paths_are_plain_globs_from_the_root() {
        let parse =
            |glob: &str| Config::parse(&format!("[receipts]\nirrelevant_paths = [\"{glob}\"]\n"));
        assert!(parse("tasks/**").is_ok());
        assert!(parse("STATE.md").is_ok());
        for bad in ["../x", "tasks/../src", "/abs", ":(attr:x)y", " "] {
            assert!(parse(bad).is_err(), "{bad} must be refused");
        }
    }
}
