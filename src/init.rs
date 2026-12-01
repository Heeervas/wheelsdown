//! `wheelsdown init`: a commented `wheelsdown.toml` for the current repository.

use crate::config::FILE;
use crate::repo::local_git;
use crate::report::CliError;
use std::path::Path;

/// The check command suggested from the files at the repository root.
fn suggested_check(root: &Path) -> (&'static str, &'static str, bool) {
    if root.join("package.json").exists() {
        return ("test", "npm test", true);
    }
    if root.join("Cargo.toml").exists() {
        return ("test", "cargo test --locked", false);
    }
    if root.join("Makefile").exists() {
        return ("test", "make test", false);
    }
    (
        "check",
        "echo 'replace with your real check command' && exit 1",
        false,
    )
}

fn template(target: &str, remote: Option<&str>, root: &Path) -> String {
    let (name, command, node) = suggested_check(root);
    let remote_line = match remote {
        Some(remote) => format!("remote = \"{remote}\""),
        None => "# remote = \"origin\"   # without a remote, landings are local only".to_string(),
    };
    let links = if node {
        "[checkout]\nlinks = [\"node_modules\"]   # symlinked from the main worktree into the scratch"
    } else {
        "# [checkout]\n# links = [\"node_modules\"]   # symlinked from the main worktree into the scratch"
    };
    format!(
        r#"# wheelsdown.toml: read from the copy committed on the target branch, never from a
# working tree. Commit it on the target before the first `wheelsdown land`.

# Branch that receives landings.
target = "{target}"
# Remote to fetch from and push to.
{remote_line}

# Each check runs with `sh -c` in the scratch worktree, on the exact candidate.
# Checks see WHEELSDOWN_BASE, WHEELSDOWN_INTEGRATION_BASE, WHEELSDOWN_TIP,
# WHEELSDOWN_CANDIDATE and WHEELSDOWN_TARGET plus an allowlisted environment.
[[checks]]
name = "{name}"
command = "{command}"
# timeout = 1800   # seconds; the check's process group is killed after it
# retries = 0      # 0 or 1; a pass that needed the retry is flaky and never reused

{links}

# Extra files or directories that decide whether a stored check result may be reused.
# [receipts]
# inputs = ["rust-toolchain.toml"]
# Paths no check reads, such as task notes: a target move only there keeps a passing result.
# irrelevant_paths = ["tasks/**"]

# [git]
# network_timeout = 300   # seconds for fetch, push and ls-remote

# Extra environment variables passed to checks.
# [env]
# pass = ["NAME"]

# Ignored paths that do not block removing a landed worktree.
# [cleanup]
# allow_ignored = ["target"]
"#
    )
}

pub fn init() -> Result<i32, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let git = local_git();
    let top = git.raw(&cwd, &["rev-parse", "--show-toplevel"])?;
    if !top.success() {
        return Err(CliError::new(
            "not inside a Git worktree",
            "run `wheelsdown init` from the repository you want to protect",
        ));
    }
    let root = Path::new(&top.stdout_text()).to_path_buf();
    let path = root.join(FILE);
    if path.exists() {
        return Err(CliError::new(
            format!("{} already exists", path.display()),
            "edit it, or move it away and run `wheelsdown init` again",
        ));
    }
    let has_main = git.resolve(&root, "refs/heads/main")?.is_some();
    let has_master = git.resolve(&root, "refs/heads/master")?.is_some();
    let target = if !has_main && has_master {
        "master"
    } else {
        "main"
    };
    let remotes = git.run(&root, &["remote"])?;
    let remote = remotes.lines().find(|name| *name == "origin");
    std::fs::write(&path, template(target, remote, &root)).map_err(anyhow::Error::from)?;
    println!("wrote {}", path.display());
    println!("next: set the real check command, then commit it on `{target}`:");
    println!("  git add {FILE} && git commit -m \"Add wheelsdown config\"");
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn every_template_parses() {
        let directory = std::env::temp_dir().join(format!("wd-init-{}", std::process::id()));
        for marker in ["package.json", "Cargo.toml", "Makefile", ""] {
            let _ = std::fs::remove_dir_all(&directory);
            std::fs::create_dir_all(&directory).unwrap();
            if !marker.is_empty() {
                std::fs::write(directory.join(marker), "").unwrap();
            }
            for remote in [Some("origin"), None] {
                let config = Config::parse(&template("main", remote, &directory)).unwrap();
                assert_eq!(config.checks.len(), 1, "{marker}");
                assert_eq!(config.remote.as_deref(), remote);
            }
        }
        let _ = std::fs::remove_dir_all(&directory);
    }
}
