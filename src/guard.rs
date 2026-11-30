//! `wheelsdown guard`: an opt-in pre-push hook that refuses direct pushes to the target.

use crate::admit::admission_config;
use crate::repo::{Repo, local_git};
use crate::report::CliError;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// First line after the shebang; identifies a hook wheelsdown wrote.
const MARKER: &str = "# wheelsdown guard v1";

fn hook_script(target: &str) -> String {
    format!(
        r#"#!/bin/sh
{MARKER}: refuses direct pushes to `{target}`; wheelsdown's own pushes set WHEELSDOWN_PUSH=1.
# Installed by `wheelsdown guard install`; remove with `wheelsdown guard uninstall`.
[ "$WHEELSDOWN_PUSH" = 1 ] && exit 0
while read local_ref local_oid remote_ref remote_oid; do
  if [ "$remote_ref" = "refs/heads/{target}" ]; then
    echo "wheelsdown guard: direct push to {target} refused; land with: wheelsdown land <branch>" >&2
    echo "  (to push anyway, once: WHEELSDOWN_PUSH=1 git push ...)" >&2
    exit 1
  fi
done
exit 0
"#
    )
}

/// `pre-push` in the hooks directory Git actually uses (honours `core.hooksPath`).
fn hook_path() -> Result<PathBuf, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let hooks = local_git().run(
        &cwd,
        &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
    )?;
    Ok(PathBuf::from(hooks).join("pre-push"))
}

enum Installed {
    Absent,
    Ours(String),
    Foreign,
}

fn installed(path: &PathBuf) -> Installed {
    let Ok(text) = fs::read_to_string(path) else {
        if path.exists() {
            return Installed::Foreign;
        }
        return Installed::Absent;
    };
    if !text.contains(MARKER) {
        return Installed::Foreign;
    }
    let target = text
        .split("refs/heads/")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default()
        .to_string();
    Installed::Ours(target)
}

pub fn guard(action: &str) -> Result<i32, CliError> {
    let path = hook_path()?;
    let shown = path.display().to_string();
    match (action, installed(&path)) {
        ("install", Installed::Absent) => {
            let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
            let repo = Repo::discover(&cwd)?;
            let git = local_git();
            let head = git.resolve(&repo.main, "HEAD")?.unwrap_or_default();
            let target = admission_config(&git, &repo, &head, false)?.target;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(anyhow::Error::from)?;
            }
            fs::write(&path, hook_script(&target)).map_err(anyhow::Error::from)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                .map_err(anyhow::Error::from)?;
            println!("installed {shown}: direct pushes to `{target}` are refused");
            Ok(0)
        }
        ("install", Installed::Ours(target)) => {
            println!("already installed at {shown} (guards `{target}`)");
            Ok(0)
        }
        ("install" | "uninstall", Installed::Foreign) => Err(CliError::new(
            format!("{shown} exists and was not written by wheelsdown; leaving it alone"),
            "add the guard to your hook by hand, or move it away and run `wheelsdown guard install`",
        )),
        ("uninstall", Installed::Ours(_)) => {
            fs::remove_file(&path).map_err(anyhow::Error::from)?;
            println!("removed {shown}");
            Ok(0)
        }
        ("uninstall", Installed::Absent) => {
            println!("not installed ({shown} does not exist)");
            Ok(0)
        }
        (_, Installed::Ours(target)) => {
            println!("installed at {shown}: guards `{target}`");
            Ok(0)
        }
        (_, Installed::Foreign) => {
            println!("not installed: {shown} is a hook wheelsdown did not write");
            Ok(0)
        }
        (_, Installed::Absent) => {
            println!("not installed ({shown} does not exist)");
            Ok(0)
        }
    }
}
